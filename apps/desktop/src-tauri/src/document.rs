//! The open document: what the person filled in and placed, and whether that is
//! saved (Plan 4.2 spec §3 and §7.1).
//!
//! The app keeps the prepared file and the values. The page gets a name without
//! a folder, sizes, fields and images, and never a path or the bytes of a file.
//! No `Debug` here shows a name, a value or an image, only how much there is.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use same_file::Handle;
use serde::{Deserialize, Serialize};

use crate::commands::one_line;
use crate::items::{Choice, Field, Item, ItemKind, Kind, PageSize, Rect};
use crate::save::{self, Place, SaveError};
use crate::worker_protocol::{Answer, CAP, Reason, Reply, Request, WorkerFailure};
use crate::workers::{Deadline, Workers};

/// The most bytes of a file, which goes to the worker in one frame.
const MAX_BYTES: u64 = CAP;
/// The most bytes of the signature's PNG, and of the initials'.
const MAX_IMAGE: usize = 4 << 20;
/// The most characters of a file name that the page gets.
const MAX_NAME_CHARS: usize = 255;
/// How many texts are named of those that a value in the file can mean.
const MAX_UNCLEAR: usize = 3;
/// How far a placed item may lie over the edge of its page, in points: as far as
/// the PDF engine allows.
const SLACK: f64 = 0.01;

/// One variant for each message that the person can get. The display form is the
/// name only, so it can be logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum DocumentError {
    #[error("Password")]
    Password,
    #[error("Signed")]
    Signed,
    #[error("Damaged")]
    Damaged,
    #[error("TooLarge")]
    TooLarge,
    #[error("TooComplex")]
    TooComplex,
    #[error("Layers")]
    Layers,
    /// A field or an annotation.
    #[error("CannotDraw")]
    CannotDraw,
    /// The system doesn't let the app read the file.
    #[error("Unreadable")]
    Unreadable,
    /// The worker didn't answer.
    #[error("Crashed")]
    Crashed,
    #[error("NoDocument")]
    NoDocument,
    /// The page asked for something that can't be, such as a page that isn't
    /// there.
    #[error("Refused")]
    Refused,
    /// An update is replacing the app, which then starts again.
    #[error("Updating")]
    Updating,
}

impl From<WorkerFailure> for DocumentError {
    fn from(failure: WorkerFailure) -> Self {
        let WorkerFailure::Refused(reason) = failure else {
            return Self::Crashed;
        };
        match reason {
            Reason::Password => Self::Password,
            Reason::Signed => Self::Signed,
            Reason::Damaged => Self::Damaged,
            Reason::TooLarge => Self::TooLarge,
            Reason::TooComplex => Self::TooComplex,
            Reason::Layers => Self::Layers,
            Reason::CannotDraw => Self::CannotDraw,
            // Only a build has items, and none is asked for here.
            Reason::Unusable { .. } => Self::Crashed,
        }
    }
}

/// The error itself isn't kept, because it could name the file.
impl From<io::Error> for DocumentError {
    fn from(_: io::Error) -> Self {
        Self::Unreadable
    }
}

/// What became of a request to open a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum OpenOutcome {
    Opened,
    /// The person chose no file.
    Cancelled,
    /// There is unsaved work, which stays as it is.
    Unsaved,
    /// The token of a file from outside is of no file any more.
    Gone,
}

/// What became of a request to close the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CloseOutcome {
    Closed,
    /// There is unsaved work, which stays as it is.
    Unsaved,
    /// A copy is being written.
    Saving,
}

/// The two images that the person makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Which {
    Signature,
    Initials,
}

// ------------------------------------------------------------------ values

/// The value of a group of fields.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum FieldValue {
    Text(String),
    /// The state that is on, of check boxes and of radio buttons alike: every
    /// button of the group with this state is on and all others are off, as in
    /// other PDF programs.
    Button(Option<String>),
    /// The export value of the option, which `tell_options_apart` can have changed.
    Choice(Option<String>),
    /// Whether the signature is drawn there.
    Signature(bool),
}

/// The name of the variant only.
impl fmt::Debug for FieldValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Text(_) => "Text",
            Self::Button(_) => "Button",
            Self::Choice(_) => "Choice",
            Self::Signature(_) => "Signature",
        })
    }
}

impl FieldValue {
    /// What the file has at one place of a field.
    fn of(field: &Field) -> Self {
        match &field.kind {
            Kind::Text { .. } => Self::Text(field.value.clone().unwrap_or_default()),
            Kind::CheckBox { on_state, checked } | Kind::Radio { on_state, checked } => {
                Self::Button(checked.then(|| on_state.clone()))
            }
            Kind::Choice { .. } => {
                // Only a blank option has an empty one (`tell_options_apart`).
                let export = field.export().filter(|export| !export.is_empty());
                Self::Choice(export.map(str::to_owned))
            }
            // One that is signed isn't opened.
            Kind::Signature => Self::Signature(false),
        }
    }

    /// What the file has for a group. `None` if its places aren't of one kind:
    /// one name is one field in a PDF.
    fn of_group(group: &[&Field]) -> Option<Self> {
        let mut values = group.iter().map(|field| Self::of(field));
        let mut found = values.next()?;
        for value in values {
            if !value.is_like(&found) {
                return None;
            }
            if found.is_empty() {
                found = value;
            }
        }
        Some(found)
    }

    fn is_like(&self, other: &Self) -> bool {
        mem::discriminant(self) == mem::discriminant(other)
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::Button(state) => state.is_none(),
            Self::Choice(export) => export.is_none(),
            Self::Signature(is_drawn) => !is_drawn,
        }
    }

    /// Whether a group whose value in the file is `own` can have this one.
    fn is_allowed(&self, own: &Self, group: &[&Field]) -> bool {
        // Whatever the file has can stay, also a text that is too long.
        if self == own {
            return true;
        }
        if !self.is_like(own) || group.iter().any(|field| field.read_only) {
            return false;
        }
        match self {
            Self::Text(text) => {
                let lengths = group.iter().filter_map(|field| match field.kind {
                    Kind::Text { max_length, .. } => max_length,
                    _ => None,
                });
                let shortest = lengths.min();
                shortest.is_none_or(|most| text.chars().count() as u64 <= u64::from(most))
            }
            Self::Button(None) | Self::Choice(None) | Self::Signature(_) => true,
            Self::Button(Some(state)) => group.iter().any(|field| match &field.kind {
                Kind::CheckBox { on_state, .. } | Kind::Radio { on_state, .. } => on_state == state,
                _ => false,
            }),
            Self::Choice(Some(export)) => group.iter().any(|field| match &field.kind {
                Kind::Choice { options, .. } => {
                    options.iter().any(|option| option.export == *export)
                }
                _ => false,
            }),
        }
    }
}

/// Everything that the person filled in and placed. The page always sends all of
/// it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Values {
    /// By the group of the field.
    pub(crate) fields: BTreeMap<String, FieldValue>,
    /// In the order in which they are drawn.
    pub(crate) placed: Vec<Placed>,
}

/// The numbers only: a group has the name of its field in it.
impl fmt::Debug for Values {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Values")
            .field("fields", &self.fields.len())
            .field("placed", &self.placed.len())
            .finish()
    }
}

/// An item that the person placed on a page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Placed {
    /// Starts at 1.
    pub(crate) page: u32,
    pub(crate) rect: Rect,
    pub(crate) kind: PlacedKind,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum PlacedKind {
    /// A date is a text too.
    Text {
        value: String,
        multiline: bool,
    },
    Check,
    Signature,
    Initials,
}

/// The name of the variant only.
impl fmt::Debug for PlacedKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Text { .. } => "Text",
            Self::Check => "Check",
            Self::Signature => "Signature",
            Self::Initials => "Initials",
        })
    }
}

/// Whether the rectangle is a place on the page.
fn is_on(rect: Rect, page: &PageSize) -> bool {
    let Rect {
        x,
        y,
        width,
        height,
    } = rect;
    [x, y, width, height].iter().all(|part| part.is_finite())
        && width > 0.0
        && height > 0.0
        && x >= -SLACK
        && y >= -SLACK
        && x + width <= page.width + SLACK
        && y + height <= page.height + SLACK
}

// ------------------------------------------------------------ the document

/// The places of each field, by group.
fn groups(fields: &[Field]) -> BTreeMap<&str, Vec<&Field>> {
    let mut groups: BTreeMap<&str, Vec<&Field>> = BTreeMap::new();
    for field in fields {
        groups.entry(field.group.as_str()).or_default().push(field);
    }
    groups
}

/// Whether choosing this is the same as choosing nothing. Many lists begin with such an
/// entry.
fn is_blank(option: &Choice) -> bool {
    option.export.is_empty() && option.display.trim().is_empty()
}

/// Gives each option of a list an export value of its own where the file's own ones don't
/// tell what is chosen: several options can have the same one, and an empty one looks like
/// no choice. They are only used in the app, because a copy has the text alone.
///
/// Where a value in the file can be one of several texts, it becomes one that names them and
/// that no option has, so that the person sees what to choose from. Answers with these
/// values, each with its group.
fn tell_options_apart(fields: &mut [Field]) -> Result<Vec<(String, String)>, DocumentError> {
    let mut changes = BTreeMap::new();
    for (group, places) in groups(fields) {
        if let Some(exports) = own_exports(&places)? {
            changes.insert(group.to_owned(), exports);
        }
    }

    let mut unclear = Vec::new();
    for field in fields {
        let Some(exports) = changes.get(&field.group) else {
            continue;
        };
        let old = field.export().map(str::to_owned);
        let Kind::Choice { options, .. } = &mut field.kind else {
            continue;
        };
        let mut texts: Vec<&str> = Vec::new();
        let mut new = None;
        for (option, export) in options.iter().zip(exports) {
            if Some(&option.export) != old.as_ref() {
                continue;
            }
            new.get_or_insert(export);
            // All blank ones mean the same.
            let text = if is_blank(option) {
                ""
            } else {
                option.display.as_str()
            };
            // More of them would only be a long text.
            if texts.len() < MAX_UNCLEAR && !texts.contains(&text) {
                texts.push(text);
            }
        }
        field.value = if texts.len() > 1 {
            let value = question(&texts, options, exports);
            unclear.push((field.group.clone(), value.clone()));
            Some(value)
        } else {
            new.cloned().or(old)
        };
        for (option, export) in options.iter_mut().zip(exports) {
            option.export.clone_from(export);
        }
    }
    Ok(unclear)
}

/// These texts of a document as one line with a question mark, and more of them if an
/// option has that already.
fn question(texts: &[&str], options: &[Choice], exports: &[String]) -> String {
    let texts = texts.iter().map(|text| text.trim());
    let texts: Vec<&str> = texts.filter(|text| !text.is_empty()).collect();
    let mut value = texts.join(" / ").replace(['\r', '\n'], " ");
    value.push('?');
    let olds = options.iter().map(|option| &option.export);
    let taken: BTreeSet<&String> = olds.chain(exports).collect();
    while taken.contains(&value) {
        value.push('?');
    }
    value
}

/// The new export values for the options of a group, or `None` if it can keep its own.
fn own_exports(places: &[&Field]) -> Result<Option<Vec<String>>, DocumentError> {
    // Each export value with its text, or with `None` if it has several.
    fn texts(options: &[Choice]) -> BTreeMap<&str, Option<&str>> {
        let mut texts = BTreeMap::new();
        for Choice { export, display } in options {
            let text = texts
                .entry(export.as_str())
                .or_insert(Some(display.as_str()));
            if *text != Some(display) {
                *text = None;
            }
        }
        texts
    }
    let is_clear = |texts: &BTreeMap<&str, Option<&str>>, option: &Choice| {
        let is_only = texts
            .get(option.export.as_str())
            .is_some_and(Option::is_some);
        is_blank(option) || (is_only && !option.export.is_empty())
    };

    let mut lists = Vec::new();
    for field in places {
        // Another kind is refused with the group.
        let Kind::Choice { options, .. } = &field.kind else {
            return Ok(None);
        };
        lists.push(options);
    }
    let needs_new = |options: &&Vec<Choice>| {
        let texts = texts(options);
        !options.iter().all(|option| is_clear(&texts, option))
    };
    if !lists.iter().any(needs_new) {
        return Ok(None);
    }
    // One name is one field in a PDF, with one list. With several, a new value would mean
    // nothing at the other places.
    let options = lists[0];
    if lists.iter().any(|other| *other != options) {
        return Err(DocumentError::Damaged);
    }

    let texts = texts(options);
    // What a new one must not be. Of a value with several lines, the first can count.
    let values = places.iter().filter_map(|field| field.value.as_deref());
    let values = values.flat_map(|value| value.split('\n').chain([value]));
    let taken: BTreeSet<&str> = texts.keys().copied().chain(values).collect();
    let new = options.iter().enumerate().map(|(index, option)| {
        if is_clear(&texts, option) {
            return option.export.clone();
        }
        let mut export = format!("#{index}");
        while taken.contains(export.as_str()) {
            export.push('#');
        }
        export
    });
    Ok(Some(new.collect()))
}

struct Open {
    /// Another number for each document that is opened.
    id: u32,
    /// Without its folder. The path isn't kept.
    name: String,
    /// Tells later whether another path is the same file: a copy is never
    /// written over the original.
    original: Handle,
    prepared: Arc<Vec<u8>>,
    pages: Vec<PageSize>,
    fields: Vec<Field>,
    /// The groups whose value in the file can't be drawn, or of which nobody knows the text.
    unusable: BTreeSet<String>,
    /// Those of which nobody knows the text. They could be drawn, but as something that the
    /// file doesn't say.
    unclear: BTreeSet<String>,
    /// The file's own values.
    first: BTreeMap<String, FieldValue>,
    values: Values,
    send: crate::server::send::View,
    /// The highest revision of the entries so far, also of discarded ones.
    floor: u64,
    unsaved: bool,
    /// How often [`Self::note_change`] was called.
    changes: u64,
    /// The last values were refused or came during an update, so the page has work
    /// that isn't here.
    refused: bool,
}

impl fmt::Debug for Open {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Open")
            .field("prepared", &self.prepared.len())
            .field("pages", &self.pages.len())
            .field("fields", &self.fields.len())
            .field("unusable", &self.unusable.len())
            .field("values", &self.values)
            .field("unsaved", &self.unsaved)
            .finish_non_exhaustive()
    }
}

impl Open {
    /// The document as the file has it. `unusable` are the places in `fields`
    /// whose value can't be drawn. One of which nobody knows the text counts as such too.
    fn new(
        name: String,
        original: Handle,
        prepared: Vec<u8>,
        pages: Vec<PageSize>,
        mut fields: Vec<Field>,
        unusable: &[usize],
    ) -> Result<Self, DocumentError> {
        let unclear = tell_options_apart(&mut fields)?;
        let groups = groups(&fields);
        let mut first = BTreeMap::new();
        for (group, places) in &groups {
            let value = FieldValue::of_group(places).ok_or(DocumentError::Damaged)?;
            first.insert((*group).to_owned(), value);
        }
        // Places of one group can have different values, of which `of_group` takes one.
        let unclear = unclear.into_iter().filter_map(|(group, text)| {
            let is_first = first.get(&group) == Some(&FieldValue::Choice(Some(text)));
            is_first.then_some(group)
        });
        let unclear: BTreeSet<String> = unclear.collect();
        let unusable: BTreeSet<String> = unusable
            .iter()
            .filter_map(|index| fields.get(*index))
            .map(|field| field.group.clone())
            .chain(unclear.iter().cloned())
            .collect();
        // Nobody could change such a value, so the file could never be saved.
        let is_fixed = |group: &String| {
            let places = groups.get(group.as_str());
            places.is_some_and(|places| places.iter().any(|field| field.read_only))
        };
        if unusable.iter().any(is_fixed) {
            return Err(DocumentError::CannotDraw);
        }
        let values = Values {
            fields: first.clone(),
            placed: Vec::new(),
        };
        Ok(Self {
            id: 0,
            name,
            original,
            prepared: Arc::new(prepared),
            pages,
            fields,
            unusable,
            unclear,
            first,
            values,
            send: Default::default(),
            floor: 0,
            unsaved: false,
            changes: 0,
            refused: false,
        })
    }

    /// There is work that no copy has. It is counted, so that a copy that is
    /// being written meanwhile doesn't pass for one that has it.
    fn note_change(&mut self) {
        self.unsaved = true;
        self.changes = self.changes.wrapping_add(1);
    }

    fn page(&self, number: u32) -> Option<&PageSize> {
        let index = usize::try_from(number).ok()?.checked_sub(1)?;
        self.pages.get(index)
    }

    /// Whether these can be the values of this document.
    fn accepts(&self, values: &Values) -> bool {
        let groups = groups(&self.fields);
        // As many groups, and each of them is there: so there is no other one.
        groups.len() == values.fields.len()
            && groups.iter().all(|(group, places)| {
                let (value, own) = (values.fields.get(*group), self.first.get(*group));
                let both = value.zip(own);
                both.is_some_and(|(value, own)| value.is_allowed(own, places))
            })
            && values.placed.iter().all(|placed| {
                let page = self.page(placed.page);
                page.is_some_and(|page| is_on(placed.rect, page))
            })
    }

    /// Whether this image is drawn somewhere.
    fn uses(&self, which: Which) -> bool {
        let kind = match which {
            Which::Signature => PlacedKind::Signature,
            Which::Initials => PlacedKind::Initials,
        };
        let mut fields = self.values.fields.values();
        self.values.placed.iter().any(|placed| placed.kind == kind)
            || (which == Which::Signature
                && fields.any(|value| *value == FieldValue::Signature(true)))
    }
}

#[derive(Default)]
struct State {
    open: Option<Open>,
    /// The files that a worker prepares now, each by a number of its own.
    opening: BTreeMap<u32, Handle>,
    /// The number of the last one.
    last_opening: u32,
    /// How many documents were opened.
    opened: u32,
    /// The two PNGs, for this run of the app and not for one document.
    signature: Option<Vec<u8>>,
    initials: Option<Vec<u8>>,
    /// A copy is being written.
    saving: bool,
    sending: bool,
    /// An update is replacing the app, so no work may begin.
    held: bool,
    /// The person wanted to end the app while there was unsaved work, and the
    /// page asks what to do with it.
    close_asked: bool,
}

impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("State")
            .field("open", &self.open)
            .field("signature", &self.signature.as_ref().map(Vec::len))
            .field("initials", &self.initials.as_ref().map(Vec::len))
            .field("saving", &self.saving)
            .field("held", &self.held)
            .field("close_asked", &self.close_asked)
            .finish()
    }
}

impl State {
    fn is_unsaved(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| open.unsaved || open.send.unsaved)
    }

    /// Whether this is the file of the open document, or of one that is being opened.
    fn is_open_file(&self, file: &Handle) -> bool {
        let open = self.open.iter().map(|open| &open.original);
        open.chain(self.opening.values()).any(|own| own == file)
    }

    fn may_close(&self) -> bool {
        !self.saving && !self.sending && !self.is_unsaved()
    }

    fn check_held(&self) -> Result<(), DocumentError> {
        if self.held {
            return Err(DocumentError::Updating);
        }
        Ok(())
    }
}

/// What a copy is built from, as it was when the person asked for it. Until this
/// is dropped, the document can't be closed or replaced, and no other copy can
/// begin.
pub(crate) struct Copying<'a> {
    documents: &'a Documents,
    /// How many changes the document had.
    changes: u64,
    /// The name of the original.
    pub(crate) name: String,
    pub(crate) prepared: Arc<Vec<u8>>,
    pub(crate) items: Vec<Item>,
    /// Where each of the items comes from.
    pub(crate) places: Vec<Place>,
    /// The PNG of the signature and that of the initials, each only if an item
    /// uses it.
    pub(crate) images: Vec<Vec<u8>>,
}

/// A file that is being opened.
struct Opening<'a> {
    documents: &'a Documents,
    number: u32,
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        self.documents.lock().opening.remove(&self.number);
    }
}

impl Copying<'_> {
    /// Whether the copy would replace the original, or a file that is being opened
    /// meanwhile.
    #[cfg(test)]
    pub(crate) fn is_original(&self, file: &Handle) -> bool {
        let state = self.documents.lock();
        // There is always a document. If not, better no copy than a lost original.
        state.open.is_none() || state.is_open_file(file)
    }

    /// The copy was written. The document counts as saved unless the person went
    /// on working meanwhile.
    pub(crate) fn mark_saved(&self) {
        let mut state = self.documents.lock();
        if let Some(open) = &mut state.open
            && open.changes == self.changes
        {
            open.unsaved = false;
        }
    }
}

impl Drop for Copying<'_> {
    fn drop(&mut self) {
        self.documents.lock().saving = false;
    }
}

/// The one document that can be open, and the person's signature and initials.
#[derive(Clone, Debug, Default)]
pub(crate) struct Documents {
    state: Arc<Mutex<State>>,
    /// Held while a page is drawn.
    drawing: Arc<tokio::sync::Mutex<()>>,
}

use crate::server::{
    Error as ServerError,
    send::{Entries, View as SendView},
};
pub(crate) struct Sending<'a>(&'a Documents);
impl Drop for Sending<'_> {
    fn drop(&mut self) {
        self.0.lock().sending = false;
    }
}
impl Documents {
    // A draft can be sent even when there is no open document.
    pub(crate) fn hold_send(&self) -> Result<Sending<'_>, ServerError> {
        let mut state = self.lock();
        if state.held {
            return Err(ServerError::Updating);
        }
        if state.sending {
            return Err(ServerError::Busy { seconds: None });
        }
        state.sending = true;
        Ok(Sending(self))
    }

    pub(crate) fn entries(&self, id: u32) -> Result<SendView, ServerError> {
        self.lock()
            .open
            .as_ref()
            .filter(|o| o.id == id)
            .map(|o| o.send.clone())
            .ok_or(ServerError::NoDocument)
    }
    pub(crate) fn edit_entries(
        &self,
        id: u32,
        change: Option<(u64, Entries)>,
    ) -> Result<(), ServerError> {
        let mut s = self.lock();
        if s.held {
            return Err(ServerError::Updating);
        }
        if s.sending {
            return Err(ServerError::Busy { seconds: None });
        }
        let o = s
            .open
            .as_mut()
            .filter(|o| o.id == id)
            .ok_or(ServerError::NoDocument)?;
        o.send = if let Some((revision, entries)) = change {
            if revision <= o.floor {
                return Err(ServerError::Stale);
            }
            o.floor = revision;
            SendView {
                revision,
                entries: Some(entries),
                unsaved: true,
                sent: false,
            }
        } else {
            // The page goes on from this number, and a lower one is refused.
            SendView {
                revision: o.floor,
                ..SendView::default()
            }
        };
        Ok(())
    }
    pub(crate) fn for_send(
        &self,
        id: u32,
        revision: u64,
    ) -> Result<(Entries, serde_json::Value), ServerError> {
        let s = self.lock();
        let o = s
            .open
            .as_ref()
            .filter(|o| o.id == id)
            .ok_or(ServerError::NoDocument)?;
        if o.send.revision != revision {
            return Err(ServerError::Stale);
        }
        if o.send.sent {
            return Err(ServerError::AlreadySent);
        }
        let e = o.send.entries.as_ref().ok_or(ServerError::Stale)?;
        Ok((e.clone(), e.recipients(&o.pages)?))
    }
    pub(crate) fn sent(&self, (id, rev): (u32, u64)) {
        if let Some(o) = self
            .lock()
            .open
            .as_mut()
            .filter(|o| o.id == id && o.send.revision == rev)
        {
            o.send.sent = true;
            o.send.unsaved = false;
        }
    }
    pub(crate) fn with_open_files<T>(&self, f: impl FnOnce(&dyn Fn(&Handle) -> bool) -> T) -> T {
        let state = self.lock();
        f(&|file| state.is_open_file(file))
    }

    /// Each change is made in one step after all checks, so what is in the lock
    /// is always whole. File replacement holds it through the final rename.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the file and opens it.
    pub(crate) async fn open_file(
        &self,
        workers: &Workers,
        path: PathBuf,
    ) -> Result<OpenOutcome, DocumentError> {
        let read = tauri::async_runtime::spawn_blocking(move || read_file(&path)).await;
        let (name, original, bytes) = read.unwrap_or(Err(DocumentError::Unreadable))?;
        self.open_bytes(workers, name, original, bytes).await
    }

    /// Has the file prepared, and opens it unless there is unsaved work by then.
    pub(crate) async fn open_bytes(
        &self,
        workers: &Workers,
        name: String,
        original: Handle,
        bytes: Vec<u8>,
    ) -> Result<OpenOutcome, DocumentError> {
        let opening = self.begin_opening(original);
        let Answer { reply, mut bytes } = workers
            .call(Request::Prepare, vec![bytes], Deadline::Prepare)
            .await?;
        let prepared = bytes.pop().ok_or(DocumentError::Crashed)?;
        let Reply::Prepared {
            pages,
            fields,
            unusable,
        } = reply
        else {
            return Err(DocumentError::Crashed);
        };

        // Dropped before `opening`, which locks too. The file changes its place in one
        // step, so `is_open_file` knows it all the time.
        let mut state = self.lock();
        let original = state.opening.remove(&opening.number);
        let original = original.ok_or(DocumentError::Crashed)?;
        let mut open = Open::new(name, original, prepared, pages, fields, &unusable)?;
        state.check_held()?;
        if !state.may_close() {
            return Ok(OpenOutcome::Unsaved);
        }
        state.opened = state.opened.wrapping_add(1);
        open.id = state.opened;
        state.open = Some(open);
        // That was about the document before.
        state.close_asked = false;
        Ok(OpenOutcome::Opened)
    }

    /// Keeps what the person filled in and placed. If any of it can't be, it
    /// couldn't be read (`None`) or an update is replacing the app, the values stay
    /// as they are. But then the page has work that isn't here, so the document
    /// counts as unsaved, and no copy can be made until values are accepted. The
    /// same values as before are no work. `document` is the ID that the page
    /// has: what was meant for another document, a signature perhaps, must not get
    /// on this one.
    pub(crate) fn set_values(
        &self,
        document: u32,
        values: Option<Values>,
    ) -> Result<(), DocumentError> {
        let mut state = self.lock();
        let held = state.check_held();
        let open = state.open.as_mut().filter(|open| open.id == document);
        if held.is_err() {
            if let Some(open) = open
                && values.as_ref() != Some(&open.values)
            {
                open.refused = true;
                open.note_change();
            }
            return held;
        }
        let open = open.ok_or(DocumentError::NoDocument)?;
        let Some(values) = values.filter(|values| open.accepts(values)) else {
            open.refused = true;
            open.note_change();
            return Err(DocumentError::Refused);
        };
        // The page always sends all values, so nothing is missing now.
        open.refused = false;
        if open.values != values {
            open.values = values;
            open.note_change();
        }
        // The person went on working.
        state.close_asked = false;
        Ok(())
    }

    /// Keeps an image until the app ends. A worker decodes it, not the app. If it is
    /// refused, or comes while an update replaces the app, the one before goes all
    /// the same: the person replaced it, so nothing may be signed with it any more.
    pub(crate) fn set_signature(&self, which: Which, png: Vec<u8>) -> Result<(), DocumentError> {
        let is_usable = !png.is_empty() && png.len() <= MAX_IMAGE;
        let png = is_usable.then_some(png);
        let mut state = self.lock();
        let held = state.check_held();
        let state = &mut *state;
        let kept = match which {
            Which::Signature => &mut state.signature,
            Which::Initials => &mut state.initials,
        };
        if *kept != png {
            *kept = png.filter(|_| held.is_ok());
            if let Some(open) = &mut state.open
                && open.uses(which)
            {
                open.note_change();
            }
        }
        held?;
        if is_usable {
            Ok(())
        } else {
            Err(DocumentError::Refused)
        }
    }

    /// Takes out what a copy of the document is built from. The person can go on
    /// working while it is written.
    pub(crate) fn begin_copy(&self, document: u32) -> Result<Copying<'_>, SaveError> {
        let mut state = self.lock();
        let state = &mut *state;
        if state.held {
            return Err(SaveError::Updating);
        }
        let open = state.open.as_ref().filter(|open| open.id == document);
        let open = open.ok_or(SaveError::NoDocument)?;
        if state.saving {
            return Err(SaveError::Saving);
        }
        if open.refused {
            return Err(SaveError::Refused);
        }
        let is_unclear = |group: &&String| open.values.fields.get(*group) == open.first.get(*group);
        if let Some(group) = open.unclear.iter().find(is_unclear) {
            return Err(SaveError::Unusable(Place::Field(group.clone())));
        }
        save::check_texts(&open.fields, &open.values)?;
        let (items, places) = save::items(&open.fields, &open.values);
        let mut used = Vec::new();
        // In the order in which the worker takes them.
        for (which, kind, png) in [
            (Which::Signature, ItemKind::Signature, &state.signature),
            (Which::Initials, ItemKind::Initials, &state.initials),
        ] {
            let places = items.iter().filter(|item| item.kind == kind).count();
            if places > 0 {
                used.push((png.as_ref().ok_or(SaveError::NoImage { which })?, places));
            }
        }
        save::check_images(used.iter().map(|(png, places)| (png.len(), *places)))?;
        let images = used.into_iter().map(|(png, _)| png.clone()).collect();
        // From here on nothing fails, so dropping the result always ends this.
        state.saving = true;
        Ok(Copying {
            documents: self,
            changes: open.changes,
            name: open.name.clone(),
            prepared: Arc::clone(&open.prepared),
            items,
            places,
            images,
        })
    }

    /// Whether this is the file of the open document, or of one that is being opened. For
    /// what is written to a place that the person chose; a copy has
    /// `Copying::is_original`.
    #[cfg(test)]
    pub(crate) fn is_open_file(&self, file: &Handle) -> bool {
        self.lock().is_open_file(file)
    }

    /// Remembers the file until the result is dropped or the document is open.
    fn begin_opening(&self, original: Handle) -> Opening<'_> {
        let mut state = self.lock();
        let number = state.last_opening.wrapping_add(1);
        state.last_opening = number;
        state.opening.insert(number, original);
        Opening {
            documents: self,
            number,
        }
    }

    /// A page as a PNG, this many pixels wide. `document` is the ID that the page
    /// has: it must not show another document's page as one of this.
    pub(crate) async fn page_image(
        &self,
        workers: &Workers,
        document: u32,
        page: u32,
        width: u32,
    ) -> Result<Vec<u8>, DocumentError> {
        // The worker takes one request at a time. So only the one whose turn it is
        // has a copy of the file.
        let _turn = self.drawing.lock().await;
        let request = Request::Render { page, width };
        let prepared = {
            let state = self.lock();
            let open = state.open.as_ref().filter(|open| open.id == document);
            let open = open.ok_or(DocumentError::NoDocument)?;
            // Else it would look as if the worker had crashed.
            if open.page(page).is_none() || !request.is_valid() {
                return Err(DocumentError::Refused);
            }
            Arc::clone(&open.prepared)
        };
        let mut answer = workers
            .call(request, vec![prepared.to_vec()], Deadline::Render)
            .await?;
        answer.bytes.pop().ok_or(DocumentError::Crashed)
    }

    /// Drops the document and its values. The two images stay. Also returns
    /// whether the person wanted to end the app, which can end now.
    ///
    /// Without `force`, unsaved work stays. That is also how the page says that
    /// the person doesn't want to end the app after all.
    pub(crate) fn close(&self, force: bool) -> (CloseOutcome, bool) {
        let mut state = self.lock();
        if state.saving || state.sending {
            state.close_asked &= force;
            return (CloseOutcome::Saving, false);
        }
        if state.is_unsaved() && !force {
            state.close_asked = false;
            return (CloseOutcome::Unsaved, false);
        }
        state.open = None;
        (CloseOutcome::Closed, mem::take(&mut state.close_asked))
    }

    /// Whether another document may take the place of this one: nothing would be
    /// lost.
    pub(crate) fn may_open(&self) -> Result<bool, DocumentError> {
        let state = self.lock();
        state.check_held()?;
        Ok(state.may_close())
    }

    /// Whether an update may replace the app now. If so, no work can begin until
    /// [`Self::release`].
    pub(crate) fn hold(&self) -> bool {
        let mut state = self.lock();
        state.held = state.may_close();
        state.held
    }

    pub(crate) fn release(&self) {
        self.lock().held = false;
    }

    pub(crate) fn is_close_asked(&self) -> bool {
        self.lock().close_asked
    }

    /// Whether the app may end now. If not, it is remembered that the person
    /// wanted it.
    pub(crate) fn ask_to_close(&self) -> bool {
        let mut state = self.lock();
        let may_close = state.may_close();
        if !may_close {
            state.close_asked = true;
        }
        may_close
    }

    /// What the page shows.
    pub(crate) fn view(&self) -> Option<View> {
        let state = self.lock();
        let open = state.open.as_ref()?;
        let fields = open.fields.iter();
        Some(View {
            id: open.id,
            name: open.name.clone(),
            pages: open.pages.clone(),
            fields: fields.map(|field| ViewField::new(field, open)).collect(),
            values: open.values.clone(),
            unsaved: open.unsaved,
            unsaved_entries: open.send.unsaved,
            has_signature: state.signature.is_some(),
            has_initials: state.initials.is_some(),
        })
    }
}

// ------------------------------------------------------------------- files

/// Opens a file only if it is a regular one. Anything else, such as a pipe or a
/// device, could have no end or let the app wait for ever.
pub(crate) fn open_regular(path: &Path) -> Result<File, DocumentError> {
    // Looking at a pipe doesn't wait, but opening it does.
    if !fs::metadata(path)?.is_file() {
        return Err(DocumentError::Damaged);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    // Another file can be there by now.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(DocumentError::Damaged);
    }
    // On Windows, `is_file` is also true for a pipe.
    #[cfg(windows)]
    if !winapi_util::file::typ(&file)?.is_disk() {
        return Err(DocumentError::Damaged);
    }
    Ok(file)
}

/// The file's name for the page, what identifies the file, and its bytes.
fn read_file(path: &Path) -> Result<(String, Handle, Vec<u8>), DocumentError> {
    let file = open_regular(path)?;
    if file.metadata()?.len() > MAX_BYTES {
        return Err(DocumentError::TooLarge);
    }
    let mut bytes = Vec::new();
    // It can grow while it is read.
    (&file).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(DocumentError::TooLarge);
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = one_line(&name, MAX_NAME_CHARS);
    Ok((name, Handle::from_file(file)?, bytes))
}

// ---------------------------------------------------------------- the page

/// What the page shows of the document. `src/api.ts` has the same names.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    id: u32,
    name: String,
    pages: Vec<PageSize>,
    fields: Vec<ViewField>,
    values: Values,
    /// A copy would have more than the last one.
    unsaved: bool,
    /// So have the entries for sending, which no copy has.
    unsaved_entries: bool,
    has_signature: bool,
    has_initials: bool,
}

/// A field at one of its places. Not the type of the worker's answer, so that a
/// change of one doesn't change the other.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewField {
    group: String,
    page: u32,
    bounds: Rect,
    read_only: bool,
    required: bool,
    /// The value is still the one in the file, which can't be drawn, or of which nobody
    /// knows the text.
    unusable: bool,
    #[serde(flatten)]
    kind: ViewKind,
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ViewKind {
    Text {
        multiline: bool,
        max_length: Option<u32>,
    },
    CheckBox {
        on_state: String,
    },
    Radio {
        on_state: String,
    },
    Choice {
        options: Vec<ViewOption>,
        combo: bool,
        multi_select: bool,
    },
    Signature,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewOption {
    export: String,
    display: String,
}

impl ViewField {
    fn new(field: &Field, open: &Open) -> Self {
        let kind = match &field.kind {
            Kind::Text {
                multiline,
                max_length,
            } => ViewKind::Text {
                multiline: *multiline,
                max_length: *max_length,
            },
            Kind::CheckBox { on_state, .. } => ViewKind::CheckBox {
                on_state: on_state.clone(),
            },
            Kind::Radio { on_state, .. } => ViewKind::Radio {
                on_state: on_state.clone(),
            },
            Kind::Choice {
                options,
                combo,
                multi_select,
            } => {
                let options = options.iter().map(|option| ViewOption {
                    export: option.export.clone(),
                    display: option.display.clone(),
                });
                ViewKind::Choice {
                    options: options.collect(),
                    combo: *combo,
                    multi_select: *multi_select,
                }
            }
            Kind::Signature => ViewKind::Signature,
        };
        Self {
            group: field.group.clone(),
            page: field.page,
            bounds: field.bounds,
            read_only: field.read_only,
            required: field.required,
            unusable: open.unusable.contains(&field.group)
                && open.values.fields.get(&field.group) == open.first.get(&field.group),
            kind,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use lopdf::{Dictionary, Object, dictionary};
    use serde_json::json;
    use tempfile::TempDir;

    use std::future::{Future, poll_fn};
    use std::pin::pin;
    use std::task::Poll;

    use super::*;
    use crate::items::Choice;
    use crate::test_pdfs::{Page, add_field, add_form, document, save_classic};
    use crate::worker::tests::workers;

    const LETTER: PageSize = PageSize {
        width: 612.0,
        height: 792.0,
        rotation: 0,
    };

    // ------------------------------------------------------------- the files

    pub(crate) fn one_page() -> lopdf::Document {
        document(&[Page::default()])
    }

    pub(crate) fn string(text: &str) -> Object {
        Object::string_literal(text)
    }

    /// The value of a field flag. The lowest bit is 1.
    pub(crate) fn bit(number: u32) -> u32 {
        1 << (number - 1)
    }

    /// The appearances of a button that is on in this state.
    fn states(doc: &mut lopdf::Document, on: &str) -> Dictionary {
        let mut states = Dictionary::new();
        for name in ["Off", on] {
            let form = add_form(doc, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "");
            states.set(name, form);
        }
        dictionary! { "N" => states }
    }

    /// Two buttons of one name, with the states `A` and `B`. `B` is on. Both are
    /// at the same place.
    pub(crate) fn add_buttons(doc: &mut lopdf::Document, name: &str, flags: u32) {
        add_buttons_at(doc, name, flags, [[100, 100, 200, 120]; 2]);
    }

    /// As [`add_buttons`], each at its own `[x0 y0 x1 y1]`.
    pub(crate) fn add_buttons_at(
        doc: &mut lopdf::Document,
        name: &str,
        flags: u32,
        places: [[i64; 4]; 2],
    ) {
        let group = doc.add_object(dictionary! {
            "FT" => "Btn", "Ff" => flags, "T" => string(name), "V" => "B",
        });
        for ((state, shown), place) in [("A", "Off"), ("B", "B")].into_iter().zip(places) {
            let look = states(doc, state);
            let place = place.map(Object::from).to_vec();
            let entries = dictionary! {
                "Parent" => group, "AS" => shown, "AP" => look, "Rect" => place,
            };
            add_field(doc, 1, entries);
        }
    }

    /// U+4E2D U+6587, which the app's fonts don't have.
    fn chinese() -> Object {
        Object::string_literal(b"\xFE\xFF\x4E\x2D\x65\x87".to_vec())
    }

    /// A file in a folder of its own.
    pub(crate) fn saved(bytes: &[u8]) -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("form.pdf");
        fs::write(&path, bytes).unwrap();
        (dir, path)
    }

    /// For a document that didn't come from a file.
    fn original() -> Handle {
        Handle::from_file(tempfile::tempfile().unwrap()).unwrap()
    }

    /// Opens a document with a real worker.
    async fn open(
        documents: &Documents,
        doc: lopdf::Document,
    ) -> Result<OpenOutcome, DocumentError> {
        let (name, bytes) = ("form.pdf".to_owned(), save_classic(doc));
        let workers = workers();
        documents
            .open_bytes(&workers, name, original(), bytes)
            .await
    }

    async fn opened(doc: lopdf::Document) -> Documents {
        let documents = Documents::default();
        let outcome = open(&documents, doc).await;
        assert_eq!(outcome, Ok(OpenOutcome::Opened));
        documents
    }

    // ------------------------------------------- documents without a worker

    pub(crate) fn field(group: &str, kind: Kind, value: Option<&str>) -> Field {
        Field {
            index: 0,
            name: group.into(),
            group: group.into(),
            kind,
            page: 1,
            bounds: rect(100.0, 100.0, 100.0, 20.0),
            value: value.map(str::to_owned),
            read_only: false,
            required: false,
        }
    }

    fn read_only(field: Field) -> Field {
        Field {
            read_only: true,
            ..field
        }
    }

    pub(crate) fn line(max_length: Option<u32>) -> Kind {
        Kind::Text {
            multiline: false,
            max_length,
        }
    }

    pub(crate) fn check_box(on_state: &str, checked: bool) -> Kind {
        Kind::CheckBox {
            on_state: on_state.into(),
            checked,
        }
    }

    pub(crate) fn list(exports: &[&str]) -> Kind {
        let option = |export: &&str| Choice {
            export: (*export).into(),
            display: format!("shown {export}"),
        };
        Kind::Choice {
            options: exports.iter().map(option).collect(),
            combo: true,
            multi_select: false,
        }
    }

    fn new(fields: Vec<Field>, unusable: &[usize]) -> Result<Open, DocumentError> {
        let (name, prepared) = ("form.pdf".to_owned(), b"%PDF-".to_vec());
        Open::new(name, original(), prepared, vec![LETTER], fields, unusable)
    }

    /// A page with these fields.
    fn with(fields: Vec<Field>) -> Documents {
        let documents = Documents::default();
        documents.lock().open = Some(new(fields, &[]).unwrap());
        documents
    }

    /// A field of each kind.
    pub(crate) fn form() -> Documents {
        with(vec![
            field("name", line(Some(5)), None),
            read_only(field("number", line(None), Some("17"))),
            field("agree", check_box("A", false), None),
            field("agree", check_box("B", true), None),
            field("colour", list(&["r", "b"]), Some("other")),
            field("sign", Kind::Signature, None),
            read_only(field("stamp", Kind::Signature, None)),
        ])
    }

    /// A document with work that isn't saved.
    pub(crate) fn unsaved() -> Documents {
        let documents = form();
        change(&documents, "name", text("Ada")).unwrap();
        documents
    }

    // ------------------------------------------------------------ the values

    pub(crate) const fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    pub(crate) fn text(value: &str) -> FieldValue {
        FieldValue::Text(value.into())
    }

    pub(crate) fn button(state: Option<&str>) -> FieldValue {
        FieldValue::Button(state.map(str::to_owned))
    }

    pub(crate) fn choice(export: Option<&str>) -> FieldValue {
        FieldValue::Choice(export.map(str::to_owned))
    }

    /// The ID of the document that is open.
    pub(crate) fn id(documents: &Documents) -> u32 {
        documents.view().unwrap().id
    }

    pub(crate) fn kept(documents: &Documents) -> Values {
        documents.view().unwrap().values
    }

    /// The values that are kept, with another one for this group.
    pub(crate) fn changed(documents: &Documents, group: &str, value: FieldValue) -> Values {
        let mut values = kept(documents);
        values.fields.insert(group.into(), value);
        values
    }

    /// As the page does for the document that is open.
    pub(crate) fn set(documents: &Documents, values: Values) -> Result<(), DocumentError> {
        documents.set_values(id(documents), Some(values))
    }

    pub(crate) fn change(
        documents: &Documents,
        group: &str,
        value: FieldValue,
    ) -> Result<(), DocumentError> {
        set(documents, changed(documents, group, value))
    }

    /// The values that are kept, with one item more.
    pub(crate) fn placed(documents: &Documents, page: u32, rect: Rect, kind: PlacedKind) -> Values {
        let mut values = kept(documents);
        values.placed.push(Placed { page, rect, kind });
        values
    }

    /// The values are refused, and the ones before are still there.
    fn assert_refused(documents: &Documents, values: Values, why: &str) {
        let before = kept(documents);
        let result = set(documents, values);
        assert_eq!(result, Err(DocumentError::Refused), "{why}");
        assert!(kept(documents) == before, "{why}: the values changed");
    }

    pub(crate) fn is_unsaved(documents: &Documents) -> bool {
        documents.lock().is_unsaved()
    }

    pub(crate) fn is_saving(documents: &Documents) -> bool {
        documents.lock().saving
    }

    /// As after a copy was written.
    fn mark_saved(documents: &Documents) {
        documents.lock().open.as_mut().unwrap().unsaved = false;
    }

    fn may_close(documents: &Documents) -> bool {
        documents.lock().may_close()
    }

    fn close_asked(documents: &Documents) -> bool {
        documents.lock().close_asked
    }

    // --------------------------------------------------------------- opening

    #[tokio::test]
    async fn document_is_none_at_start() {
        let documents = Documents::default();
        assert!(documents.view().is_none());
        assert!(may_close(&documents));
        let result = documents.set_values(1, Some(Values::default()));
        assert_eq!(result, Err(DocumentError::NoDocument));
        let workers = workers();
        let result = documents.page_image(&workers, 1, 1, 100).await;
        assert_eq!(result, Err(DocumentError::NoDocument));
        assert_eq!(workers.started(), 0);
        assert_eq!(documents.close(false), (CloseOutcome::Closed, false));
    }

    #[tokio::test]
    async fn open_reads_and_prepares() {
        let mut doc = one_page();
        let entries = dictionary! { "FT" => "Tx", "T" => string("city"), "V" => string("Berlin") };
        add_field(&mut doc, 1, entries);
        let (_dir, path) = saved(&save_classic(doc));
        let documents = Documents::default();
        let result = documents.open_file(&workers(), path.clone()).await;
        assert_eq!(result, Ok(OpenOutcome::Opened));

        let view = documents.view().unwrap();
        assert_eq!(view.name, "form.pdf");
        assert_eq!(view.pages, [LETTER]);
        assert_eq!(view.fields.len(), 1);
        assert!(view.values.fields["=city"] == text("Berlin"));
        assert!(!view.unsaved && !view.has_signature && !view.has_initials);
        let state = documents.lock();
        let open = state.open.as_ref().unwrap();
        assert!(open.prepared.starts_with(b"%PDF-"));
        assert!(open.original == Handle::from_path(&path).unwrap());
        assert!(open.original != original());
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_used_says_why() {
        let (dir, path) = saved(b"not a PDF");
        let folder = dir.path().to_owned();
        for (path, expected) in [
            (path, DocumentError::Damaged),
            (folder.join("missing.pdf"), DocumentError::Unreadable),
            (folder, DocumentError::Damaged),
        ] {
            let documents = Documents::default();
            let result = documents.open_file(&workers(), path).await;
            assert_eq!(result, Err(expected));
            assert!(documents.view().is_none());
        }
    }

    #[tokio::test]
    async fn too_large_is_refused() {
        let (_dir, path) = saved(b"");
        // Only the length: nothing is written.
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(256 * 1024 * 1024 + 1).unwrap();
        let workers = workers();
        let result = Documents::default().open_file(&workers, path).await;
        assert_eq!(result, Err(DocumentError::TooLarge));
        assert_eq!(workers.started(), 0);
    }

    /// Opening the pipe would wait for ever, because nobody writes to it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_fifo_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pipe.pdf");
        // `rustix` can't make one on macOS.
        let mut command = std::process::Command::new("mkfifo");
        assert!(command.arg(&path).status().unwrap().success());
        let workers = workers();
        let result = Documents::default().open_file(&workers, path).await;
        assert_eq!(result, Err(DocumentError::Damaged));
        assert_eq!(workers.started(), 0);
    }

    #[tokio::test]
    async fn values_start_from_the_file() {
        let mut doc = one_page();
        for entries in [
            dictionary! { "FT" => "Tx", "T" => string("city"), "V" => string("Berlin") },
            dictionary! { "FT" => "Tx", "T" => string("empty") },
            dictionary! {
                "FT" => "Ch", "T" => string("colour"), "V" => string("b"),
                "Opt" => vec![string("r"), string("b")],
            },
            dictionary! { "FT" => "Ch", "T" => string("none"), "Opt" => vec![string("r")] },
            dictionary! { "FT" => "Sig", "T" => string("sign") },
        ] {
            add_field(&mut doc, 1, entries);
        }
        add_buttons(&mut doc, "agree", 0);
        add_buttons(&mut doc, "size", bit(16));

        let values = kept(&opened(doc).await);
        let expected = [
            ("=agree", button(Some("B"))),
            ("=city", text("Berlin")),
            ("=colour", choice(Some("b"))),
            ("=empty", text("")),
            ("=none", choice(None)),
            ("=sign", FieldValue::Signature(false)),
            ("=size", button(Some("B"))),
        ];
        assert_eq!(values.fields.len(), expected.len());
        for (group, value) in expected {
            assert!(values.fields[group] == value, "{group}");
        }
        assert!(values.placed.is_empty());
    }

    #[test]
    fn a_group_starts_with_the_first_value_there_is() {
        let documents = with(vec![
            field("text", line(None), None),
            field("text", line(None), Some("one")),
            field("text", line(None), Some("two")),
            field("box", check_box("A", true), None),
            field("box", check_box("B", true), None),
        ]);
        let values = kept(&documents);
        assert!(values.fields["text"] == text("one"));
        assert!(values.fields["box"] == button(Some("A")));

        // What is shown of a choice, as the export value.
        for (value, expected) in [
            (Some("b"), Some("b")),
            (Some("r\nb"), Some("r")),
            (Some("b\nr"), Some("b\nr")),
            (Some("other\nr"), Some("other")),
            (Some(""), None),
            (None, None),
        ] {
            let documents = with(vec![field("list", list(&["r", "b", "b\nr"]), value)]);
            let values = kept(&documents);
            assert!(values.fields["list"] == choice(expected), "{value:?}");
        }
    }

    /// The options as the page gets them: export value and text.
    fn options(documents: &Documents) -> Vec<(String, String)> {
        let view = documents.view().unwrap();
        let ViewKind::Choice { options, .. } = &view.fields[0].kind else {
            panic!("no list");
        };
        let pairs = options.iter();
        pairs
            .map(|option| (option.export.clone(), option.display.clone()))
            .collect()
    }

    /// A list with these export values and texts.
    fn pairs(pairs: &[(&str, &str)]) -> Kind {
        let option = |(export, display): &(&str, &str)| Choice {
            export: (*export).into(),
            display: (*display).into(),
        };
        Kind::Choice {
            options: pairs.iter().map(option).collect(),
            combo: true,
            multi_select: false,
        }
    }

    /// What a copy has for the one field, after the page has chosen this option.
    #[track_caller]
    fn drawn_for(documents: &Documents, index: usize) -> String {
        let (export, _) = options(documents).swap_remove(index);
        change(documents, "list", choice(Some(&export))).unwrap();
        drawn(documents)
    }

    /// The one text in a copy, or "" if there is none.
    #[track_caller]
    fn drawn(documents: &Documents) -> String {
        let copying = documents.begin_copy(id(documents)).unwrap();
        let texts = copying.items.iter().map(|item| match &item.kind {
            ItemKind::Text { value, .. } => value.clone(),
            other => panic!("no text: {other:?}"),
        });
        let texts: Vec<String> = texts.collect();
        assert!(texts.len() <= 1);
        texts.concat()
    }

    #[test]
    fn each_option_can_be_chosen() {
        let own = [
            ("r", "Red"),
            ("x", "One"),
            ("x", "Two"),
            ("", "Not applicable"),
            // The same twice is no question, and neither is a name like a new one.
            ("s", "Same"),
            ("s", "Same"),
            ("#1", "A number"),
            ("#1#", "Another"),
        ];
        let documents = with(vec![field("list", pairs(&own), None)]);
        assert!(kept(&documents).fields["list"] == choice(None));
        assert_eq!(drawn(&documents), "");
        for (index, (_, display)) in own.iter().enumerate() {
            assert_eq!(drawn_for(&documents, index), *display);
        }

        let found = options(&documents);
        assert!(
            found
                .iter()
                .map(|(_, display)| display)
                .eq(own.map(|(_, display)| display))
        );
        // Only what needs another one has it.
        let exports: Vec<&str> = found.iter().map(|(export, _)| export.as_str()).collect();
        assert_eq!(exports, ["r", "#1##", "#2", "#3", "s", "s", "#1", "#1#"]);
        // The file's own ones mean nothing any more.
        for export in ["x", ""] {
            let values = changed(&documents, "list", choice(Some(export)));
            assert_refused(&documents, values, export);
        }
    }

    /// Without a change by the person, also where nobody can change it.
    #[test]
    fn an_empty_export_value_is_a_choice() {
        let own = [("a", "Yes"), ("", "Not applicable")];
        let list = |value| field("list", pairs(&own), value);
        for field in [list(Some("")), read_only(list(Some("")))] {
            let documents = with(vec![field]);
            assert_eq!(drawn(&documents), "Not applicable");
            assert!(!documents.view().unwrap().fields[0].unusable);
        }
        // Nothing is chosen in a file that says nothing.
        assert_eq!(drawn(&with(vec![list(None)])), "");
    }

    #[test]
    fn a_value_of_several_options_must_be_chosen_again() {
        let own = [
            ("x", "One"),
            ("x", "Two"),
            ("", "None"),
            ("", " "),
            ("", "Other"),
        ];
        let list = |value| field("list", pairs(&own), value);
        let is_marked =
            |documents: &Documents| documents.view().unwrap().fields.iter().all(|f| f.unusable);

        for (value, shown) in [("x", "One / Two?"), ("", "None / Other?")] {
            let documents = with(vec![list(Some(value)), list(Some(value))]);
            assert!(is_marked(&documents));
            // It isn't empty, or the page would take it for no choice, and none of the
            // options.
            assert!(kept(&documents).fields["list"] == choice(Some(shown)));
            assert!(
                options(&documents)
                    .iter()
                    .all(|(export, _)| export != shown)
            );
            // Not only the page keeps it out of a copy.
            let refused = documents.begin_copy(id(&documents)).err();
            let place = Place::Field("list".into());
            assert_eq!(refused, Some(SaveError::Unusable(place)));

            let (export, _) = options(&documents).swap_remove(0);
            for value in [choice(Some(&export)), choice(None)] {
                change(&documents, "list", value).unwrap();
                assert!(!is_marked(&documents));
                assert!(documents.begin_copy(id(&documents)).is_ok());
            }
            // Nobody could choose there.
            let result = new(vec![read_only(list(Some(value)))], &[]);
            assert_eq!(result.err(), Some(DocumentError::CannotDraw), "{value:?}");
        }
        // Another value is clear, also one that looks like a new export value.
        for value in ["other", "#0", "#0\nx"] {
            let documents = with(vec![read_only(list(Some(value)))]);
            assert_eq!(Some(&*drawn(&documents)), value.split('\n').next());
        }
    }

    /// The first value counts, as for the other kinds.
    #[test]
    fn places_with_different_values() {
        let own = [("r", "Red"), ("x", "One"), ("x", "Two")];
        let list = |value| field("list", pairs(&own), Some(value));

        let documents = with(vec![list("r"), list("x")]);
        assert!(kept(&documents).fields["list"] == choice(Some("r")));
        let marked = |documents: &Documents| documents.view().unwrap().fields[0].unusable;
        assert!(!marked(&documents));
        // Also after another one was chosen in between.
        for index in [1, 0] {
            let (export, _) = options(&documents).swap_remove(index);
            change(&documents, "list", choice(Some(&export))).unwrap();
            assert!(documents.begin_copy(id(&documents)).is_ok());
        }

        let documents = with(vec![list("x"), list("r")]);
        assert!(marked(&documents));
        assert!(documents.begin_copy(id(&documents)).is_err());
        change(&documents, "list", choice(Some("r"))).unwrap();
        assert!(documents.begin_copy(id(&documents)).is_ok());
    }

    /// Neither its first line nor what it is shown as can be taken for an option.
    #[test]
    fn an_unclear_value_is_never_another_option() {
        let own = [
            ("a\nb", "One\nline"),
            ("a\nb", "Two"),
            ("a\nb", "Three"),
            ("a\nb", "Four"),
            ("a", "Another"),
            ("One line / Two / Three?", "The same"),
        ];
        let documents = with(vec![field("list", pairs(&own), Some("a\nb"))]);
        let shown = "One line / Two / Three??";
        assert!(kept(&documents).fields["list"] == choice(Some(shown)));
    }

    /// Many lists begin with an entry without a text. A required one is still empty then,
    /// and the page knows that by the empty value.
    #[test]
    fn a_blank_option_is_no_choice() {
        for display in ["", " "] {
            let own = [
                ("", display),
                ("a", "A"),
                ("x", "One"),
                ("x", "Two"),
                ("", "\t"),
            ];
            let documents = with(vec![field("list", pairs(&own), Some(""))]);
            assert!(kept(&documents).fields["list"] == choice(None));
            assert_eq!(options(&documents)[0].0, "");
            assert_eq!(drawn_for(&documents, 1), "A");
            assert_eq!(drawn_for(&documents, 0).trim(), "");
            assert!(kept(&documents).fields["list"] == choice(Some("")));
        }
    }

    #[test]
    fn different_lists_under_one_name() {
        let fields = |one: &[(&str, &str)], other: &[(&str, &str)]| {
            vec![
                field("same", pairs(one), None),
                field("same", pairs(other), None),
            ]
        };
        let (clear, unclear) = ([("a", "A")], [("a", "A"), ("a", "B")]);
        assert!(new(fields(&clear, &[("a", "C")]), &[]).is_ok());
        // Blank options tell enough as they are.
        let longer = [("", ""), ("a", "A"), ("b", "B")];
        assert!(new(fields(&longer[..2], &longer), &[]).is_ok());
        assert!(new(fields(&unclear, &unclear), &[]).is_ok());
        for fields in [fields(&clear, &unclear), fields(&unclear, &clear)] {
            assert_eq!(new(fields, &[]).err(), Some(DocumentError::Damaged));
        }
    }

    /// As it comes from a real file.
    #[tokio::test]
    async fn options_of_a_file_are_told_apart() {
        let pair =
            |export: &str, display: &str| Object::Array(vec![string(export), string(display)]);
        let with_value = |value: &str| {
            let mut doc = one_page();
            let options = vec![
                pair("", "Not applicable"),
                pair("x", "One"),
                pair("x", "Two"),
            ];
            let entries = dictionary! {
                "FT" => "Ch", "Ff" => bit(18), "T" => string("list"),
                "V" => string(value), "Opt" => options,
            };
            add_field(&mut doc, 1, entries);
            doc
        };
        let documents = opened(with_value("")).await;
        assert_eq!(drawn(&documents), "Not applicable");
        let (export, display) = options(&documents).swap_remove(2);
        assert_eq!(display, "Two");
        change(&documents, "=list", choice(Some(&export))).unwrap();
        assert_eq!(drawn(&documents), "Two");

        let documents = opened(with_value("x")).await;
        assert!(documents.view().unwrap().fields[0].unusable);
    }

    #[test]
    fn two_kinds_under_one_name_are_refused() {
        for (one, other) in [
            (line(None), Kind::Signature),
            (list(&["r"]), line(None)),
            (check_box("A", false), list(&["r"])),
        ] {
            let fields = vec![field("same", one, None), field("same", other, None)];
            assert_eq!(new(fields, &[]).err(), Some(DocumentError::Damaged));
        }
        // Check boxes and radio buttons are both buttons.
        let radio = Kind::Radio {
            on_state: "B".into(),
            checked: false,
        };
        let one = field("same", check_box("A", false), None);
        assert!(new(vec![one, field("same", radio, None)], &[]).is_ok());
    }

    #[tokio::test]
    async fn read_only_value_that_cannot_be_drawn_is_refused_at_open() {
        let with_flags = |flags: u32| {
            let mut doc = one_page();
            let entries = dictionary! { "FT" => "Tx", "Ff" => flags, "V" => chinese() };
            add_field(&mut doc, 1, entries);
            doc
        };
        let documents = Documents::default();
        let result = open(&documents, with_flags(bit(1))).await;
        assert_eq!(result, Err(DocumentError::CannotDraw));
        assert!(documents.view().is_none());

        // One that can be changed is only marked.
        let documents = opened(with_flags(0)).await;
        assert!(documents.view().unwrap().fields[0].unusable);
    }

    /// A page that is loaded again marks only what still has to be changed.
    #[test]
    fn only_the_value_of_the_file_is_unusable() {
        let one = field("same", line(None), Some("x"));
        let documents = Documents::default();
        let open = new(
            vec![one.clone(), one, field("other", line(None), None)],
            &[0],
        )
        .unwrap();
        documents.lock().open = Some(open);
        let marked = || {
            let fields = documents.view().unwrap().fields;
            fields
                .iter()
                .map(|field| field.unusable)
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(), [true, true, false]);
        // The page sends all values, also those that it hasn't changed.
        change(&documents, "other", text("y")).unwrap();
        assert_eq!(marked(), [true, true, false]);
        for value in ["", "y"] {
            change(&documents, "same", text(value)).unwrap();
            assert_eq!(marked(), [false; 3], "{value:?}");
        }
        change(&documents, "same", text("x")).unwrap();
        assert_eq!(marked(), [true, true, false]);
    }

    /// The value belongs to all places of the name, so one read-only place is
    /// enough.
    #[test]
    fn an_unusable_value_that_another_place_fixes_is_refused() {
        let fields = || {
            let one = field("same", line(None), Some("x"));
            vec![one.clone(), read_only(one)]
        };
        assert_eq!(new(fields(), &[0]).err(), Some(DocumentError::CannotDraw));
        assert!(new(fields(), &[]).is_ok());
    }

    /// From when a worker gets it, or an export could replace the file meanwhile.
    #[tokio::test]
    async fn a_file_is_known_while_it_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        fs::write(&path, save_classic(one_page())).unwrap();
        let handle = || Handle::from_path(&path).unwrap();
        let (documents, workers) = (Documents::default(), workers());
        let bytes = || fs::read(&path).unwrap();
        let begin = |bytes| documents.open_bytes(&workers, "a.pdf".into(), handle(), bytes);

        {
            let mut opening = pin!(begin(bytes()));
            // Exactly once, so it has begun and can't have its answer, however fast a
            // worker is.
            let once = poll_fn(|cx| Poll::Ready(opening.as_mut().poll(cx).is_pending()));
            assert!(once.await);
            assert!(documents.lock().open.is_none());
            assert!(documents.is_open_file(&handle()));
            assert!(!documents.is_open_file(&original()));
            assert_eq!(opening.await, Ok(OpenOutcome::Opened));
        }
        assert!(documents.is_open_file(&handle()));
        assert!(documents.lock().opening.is_empty());

        assert_eq!(documents.close(true).0, CloseOutcome::Closed);
        assert!(!documents.is_open_file(&handle()));
        // One that can't be opened, and one that is given up.
        assert!(begin(b"no PDF".to_vec()).await.is_err());
        assert!(!documents.is_open_file(&handle()));
        {
            let mut opening = pin!(begin(bytes()));
            let once = poll_fn(|cx| Poll::Ready(opening.as_mut().poll(cx).is_pending()));
            assert!(once.await);
            assert!(documents.is_open_file(&handle()));
        }
        assert!(!documents.is_open_file(&handle()));
    }

    #[tokio::test]
    async fn open_over_unsaved_is_refused() {
        let documents = unsaved();
        let before = kept(&documents);
        let result = open(&documents, one_page()).await;
        assert_eq!(result, Ok(OpenOutcome::Unsaved));
        assert!(kept(&documents) == before);

        // Nor while a copy is written.
        mark_saved(&documents);
        documents.lock().saving = true;
        let result = open(&documents, one_page()).await;
        assert_eq!(result, Ok(OpenOutcome::Unsaved));
        assert!(kept(&documents) == before);

        documents.lock().saving = false;
        documents.lock().close_asked = true;
        let result = open(&documents, one_page()).await;
        assert_eq!(result, Ok(OpenOutcome::Opened));
        assert!(kept(&documents) == Values::default());
        assert!(!close_asked(&documents));
    }

    #[tokio::test]
    async fn values_of_another_document_are_refused() {
        let documents = opened(one_page()).await;
        let first = documents.view().unwrap().id;
        let place = rect(10.0, 10.0, 50.0, 20.0);
        // It would fit on the next document as well.
        let values = placed(&documents, 1, place, PlacedKind::Signature);
        assert_eq!(open(&documents, one_page()).await, Ok(OpenOutcome::Opened));
        let result = documents.set_values(first, Some(values.clone()));
        assert_eq!(result, Err(DocumentError::NoDocument));
        assert!(kept(&documents) == Values::default());
        assert!(!is_unsaved(&documents));
        assert_eq!(set(&documents, values), Ok(()));
    }

    #[tokio::test]
    async fn no_work_begins_while_the_app_is_replaced() {
        let updating = Err(DocumentError::Updating);
        let documents = form();
        let before = kept(&documents);
        assert!(documents.hold());
        assert_eq!(change(&documents, "name", text("Ada")), updating);
        let signature = documents.set_signature(Which::Signature, vec![1]);
        assert_eq!(signature, updating);
        let result = open(&documents, one_page()).await;
        assert_eq!(result, Err(DocumentError::Updating));
        assert!(kept(&documents) == before);
        assert!(!documents.view().unwrap().has_signature);

        documents.release();
        assert_eq!(change(&documents, "name", text("Ada")), Ok(()));
        assert!(!documents.hold(), "unsaved work");
        assert_eq!(change(&documents, "name", text("Bo")), Ok(()));
    }

    #[tokio::test]
    async fn page_image_is_png() {
        let documents = opened(one_page()).await;
        let workers = workers();
        let id = documents.view().unwrap().id;
        let png = documents.page_image(&workers, id, 1, 100).await.unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(png[16..20], 100_u32.to_be_bytes());
        assert_eq!(workers.started(), 1);

        for (page, width) in [(0, 100), (2, 100), (1, 0), (1, 8193)] {
            let result = documents.page_image(&workers, id, page, width).await;
            assert_eq!(result, Err(DocumentError::Refused), "{page}, {width}");
        }
        assert_eq!(workers.started(), 1);

        // The page still has the document before.
        assert_eq!(open(&documents, one_page()).await, Ok(OpenOutcome::Opened));
        let result = documents.page_image(&workers, id, 1, 100).await;
        assert_eq!(result, Err(DocumentError::NoDocument));
        assert_eq!(workers.started(), 1);
        let result = documents.page_image(&workers, id + 1, 1, 100).await;
        assert!(result.is_ok());
    }

    // ---------------------------------------------------------------- values

    #[test]
    fn set_values_marks_unsaved() {
        let documents = form();
        set(&documents, kept(&documents)).unwrap();
        assert!(!is_unsaved(&documents), "the same values");

        for (group, value) in [
            ("name", text("Ada")),
            ("agree", button(Some("A"))),
            ("agree", button(None)),
            ("colour", choice(Some("r"))),
            ("colour", choice(None)),
            ("sign", FieldValue::Signature(true)),
        ] {
            let documents = form();
            change(&documents, group, value.clone()).unwrap();
            assert!(kept(&documents).fields[group] == value, "{group}");
            assert!(documents.view().unwrap().unsaved, "{group}");
        }

        let place = rect(10.0, 10.0, 50.0, 20.0);
        let values = placed(&documents, 1, place, PlacedKind::Check);
        set(&documents, values.clone()).unwrap();
        assert!(kept(&documents) == values);
        assert!(is_unsaved(&documents));
    }

    /// Later work is then only in the page, so it must not be lost without a
    /// question.
    #[test]
    fn refused_values_mark_unsaved() {
        let documents = form();
        let values = changed(&documents, "unknown", text(""));
        assert_refused(&documents, values, "an unknown group");
        assert!(is_unsaved(&documents));
        assert_eq!(documents.close(false), (CloseOutcome::Unsaved, false));

        // What couldn't be read.
        mark_saved(&documents);
        let id = documents.view().unwrap().id;
        let refused = Err(DocumentError::Refused);
        assert_eq!(documents.set_values(id, None), refused);
        assert!(is_unsaved(&documents));

        // Values for another document say nothing about this one.
        mark_saved(&documents);
        let no_document = Err(DocumentError::NoDocument);
        assert_eq!(documents.set_values(id + 1, None), no_document);
        assert!(!is_unsaved(&documents));

        // Nor may what comes while an update replaces the app be lost.
        assert!(documents.hold());
        let updating = Err(DocumentError::Updating);
        assert_eq!(documents.set_values(id, None), updating);
        assert!(is_unsaved(&documents));
    }

    /// If the update fails, the page sends its work again. Until then no copy may
    /// be made without it.
    #[test]
    fn values_that_come_during_an_update_are_not_left_out() {
        let updating = Err(DocumentError::Updating);
        let documents = form();
        let id = id(&documents);
        let before = kept(&documents);
        let later = changed(&documents, "name", text("Ada"));

        // Neither is work on this document.
        assert!(documents.hold());
        assert_eq!(set(&documents, before.clone()), updating);
        assert_eq!(documents.set_values(id + 1, None), updating);
        assert!(!is_unsaved(&documents));
        documents.release();
        drop(documents.begin_copy(id).unwrap());

        assert!(documents.hold());
        assert_eq!(set(&documents, later.clone()), updating);
        assert!(kept(&documents) == before);
        assert_eq!(documents.close(false), (CloseOutcome::Unsaved, false));
        documents.release();
        let error = documents.begin_copy(id).err();
        assert_eq!(error, Some(SaveError::Refused));
        assert!(!documents.hold(), "unsaved work");

        assert_eq!(set(&documents, later), Ok(()));
        drop(documents.begin_copy(id).unwrap());
    }

    #[test]
    fn a_copy_that_would_be_too_large_does_not_begin() {
        let documents = form();
        let which = Which::Signature;
        documents.set_signature(which, vec![1; MAX_IMAGE]).unwrap();
        let id = id(&documents);
        let place = |kind: fn() -> PlacedKind, places: usize| {
            let placed = (0..places).map(|_| Placed {
                page: 1,
                rect: rect(10.0, 10.0, 20.0, 20.0),
                kind: kind(),
            });
            let mut state = documents.lock();
            state.open.as_mut().unwrap().values.placed = placed.collect();
        };
        let too_large = Some(SaveError::TooLarge);

        // 64 of the largest images are the limit.
        place(|| PlacedKind::Signature, 65);
        assert_eq!(documents.begin_copy(id).err(), too_large);
        assert!(!documents.lock().saving);
        place(|| PlacedKind::Signature, 64);
        assert_eq!(documents.begin_copy(id).unwrap().images.len(), 1);

        let text = || PlacedKind::Text {
            value: "a".repeat(2 << 20),
            multiline: true,
        };
        place(text, 9);
        assert_eq!(documents.begin_copy(id).err(), too_large);
        assert!(!documents.lock().saving);
    }

    #[test]
    fn an_image_that_comes_during_an_update_replaces_the_one_before() {
        let updating = Err(DocumentError::Updating);
        let documents = form();
        change(&documents, "sign", FieldValue::Signature(true)).unwrap();
        let which = Which::Signature;
        for which in [which, Which::Initials] {
            documents.set_signature(which, vec![1]).unwrap();
        }
        mark_saved(&documents);

        assert!(documents.hold());
        assert_eq!(documents.set_signature(which, vec![1]), updating);
        assert!(documents.view().unwrap().has_signature, "the same image");
        let result = documents.set_signature(Which::Initials, vec![2]);
        assert_eq!(result, updating);
        assert!(!is_unsaved(&documents), "the initials aren't used");
        assert_eq!(documents.set_signature(which, vec![2]), updating);
        assert!(is_unsaved(&documents));
        let view = documents.view().unwrap();
        assert!(!view.has_signature && !view.has_initials);
        documents.release();

        let id = id(&documents);
        let error = documents.begin_copy(id).err();
        assert_eq!(error, Some(SaveError::NoImage { which }));
        documents.set_signature(which, vec![2]).unwrap();
        assert_eq!(documents.begin_copy(id).unwrap().images, [[2]]);
    }

    #[test]
    fn set_values_refuses_unknown_groups_pages_and_rectangles_off_the_page() {
        let documents = unsaved();
        let unknown = changed(&documents, "unknown", text(""));
        assert_refused(&documents, unknown, "an unknown group");
        let mut missing = kept(&documents);
        missing.fields.remove("sign");
        assert_refused(&documents, missing.clone(), "a missing group");
        missing.fields.insert("unknown".into(), text(""));
        assert_refused(&documents, missing, "another group");
        for (group, value) in [
            ("name", FieldValue::Signature(true)),
            ("sign", text("")),
            ("agree", choice(None)),
            ("agree", button(Some("C"))),
            ("colour", choice(Some("g"))),
        ] {
            let values = changed(&documents, group, value);
            assert_refused(&documents, values, group);
        }

        let good = rect(10.0, 10.0, 50.0, 20.0);
        for page in [0, 2, u32::MAX] {
            let values = placed(&documents, page, good, PlacedKind::Check);
            assert_refused(&documents, values, &format!("page {page}"));
        }
        for bad in [
            rect(-0.02, 10.0, 50.0, 20.0),
            rect(10.0, -0.02, 50.0, 20.0),
            rect(562.02, 10.0, 50.0, 20.0),
            rect(10.0, 772.02, 50.0, 20.0),
            rect(10.0, 10.0, 0.0, 20.0),
            rect(10.0, 10.0, 50.0, -1.0),
            rect(f64::NAN, 10.0, 50.0, 20.0),
            rect(10.0, f64::NEG_INFINITY, 50.0, 20.0),
            rect(10.0, 10.0, f64::INFINITY, 20.0),
            rect(10.0, 10.0, 50.0, f64::NAN),
            rect(f64::MAX, 10.0, f64::MAX, 20.0),
        ] {
            let values = placed(&documents, 1, bad, PlacedKind::Check);
            assert_refused(&documents, values, &format!("{bad:?}"));
        }

        // The whole page, and as far over its edge as the engine allows.
        for good in [
            rect(0.0, 0.0, 612.0, 792.0),
            rect(-0.005, -0.005, 612.01, 792.01),
        ] {
            let values = placed(&documents, 1, good, PlacedKind::Check);
            assert_eq!(set(&documents, values), Ok(()), "{good:?}");
        }
    }

    #[test]
    fn read_only_value_cannot_change() {
        let documents = unsaved();
        let values = changed(&documents, "number", text("18"));
        assert_refused(&documents, values, "a read-only text");
        let values = changed(&documents, "stamp", FieldValue::Signature(true));
        assert_refused(&documents, values, "a read-only signature");
        assert_eq!(change(&documents, "number", text("17")), Ok(()));

        // One read-only place fixes the value of all of them.
        let one = field("same", line(None), Some("x"));
        let documents = with(vec![one.clone(), read_only(one)]);
        let values = changed(&documents, "same", text("y"));
        assert_refused(&documents, values, "a read-only place");
    }

    #[test]
    fn max_length_is_enforced() {
        let documents = form();
        // Characters, not bytes.
        assert_eq!(change(&documents, "name", text("ééééé")), Ok(()));
        let values = changed(&documents, "name", text("123456"));
        assert_refused(&documents, values, "too long");
        assert!(kept(&documents).fields["name"] == text("ééééé"));

        // The shortest of all places counts.
        let documents = with(vec![
            field("same", line(Some(9)), None),
            field("same", line(Some(3)), None),
            field("same", line(None), None),
        ]);
        assert_eq!(change(&documents, "same", text("123")), Ok(()));
        let values = changed(&documents, "same", text("1234"));
        assert_refused(&documents, values, "too long for one place");
    }

    #[test]
    fn a_longer_text_of_the_file_can_stay() {
        let documents = with(vec![
            field("long", line(Some(3)), Some("12345")),
            field("other", line(None), None),
        ]);
        assert_eq!(change(&documents, "other", text("x")), Ok(()));
        assert_eq!(change(&documents, "long", text("")), Ok(()));
        // Back to what the file has.
        assert_eq!(change(&documents, "long", text("12345")), Ok(()));
        let values = changed(&documents, "long", text("12346"));
        assert_refused(&documents, values, "another long text");
    }

    #[test]
    fn check_boxes_of_one_name_have_one_state() {
        let documents = form();
        assert!(kept(&documents).fields["agree"] == button(Some("B")));
        for state in [Some("A"), None, Some("B")] {
            assert_eq!(change(&documents, "agree", button(state)), Ok(()));
            assert!(kept(&documents).fields["agree"] == button(state));
        }
        for state in ["C", "Off", "", "a"] {
            let values = changed(&documents, "agree", button(Some(state)));
            assert_refused(&documents, values, state);
        }
    }

    #[test]
    fn a_choice_that_is_no_option_can_stay() {
        let documents = form();
        assert_eq!(change(&documents, "colour", choice(Some("r"))), Ok(()));
        assert_eq!(change(&documents, "colour", choice(Some("other"))), Ok(()));
        // The text of an option isn't its value.
        let values = changed(&documents, "colour", choice(Some("shown r")));
        assert_refused(&documents, values, "a text that is shown");
    }

    // --------------------------------------------------- signature, initials

    #[test]
    fn signature_has_a_size() {
        let documents = Documents::default();
        let set = |png: Vec<u8>| documents.set_signature(Which::Signature, png);
        for bad in [Vec::new(), vec![2; 4 * 1024 * 1024 + 1]] {
            assert_eq!(set(vec![1; 4 * 1024 * 1024]), Ok(()));
            assert!(documents.lock().signature.is_some());
            assert_eq!(set(bad), Err(DocumentError::Refused));
            assert!(documents.lock().signature.is_none());
        }
        let state = documents.lock();
        assert!(state.initials.is_none());
    }

    #[test]
    fn a_refused_signature_replaces_the_one_before() {
        let documents = form();
        change(&documents, "sign", FieldValue::Signature(true)).unwrap();
        documents.set_signature(Which::Signature, vec![1]).unwrap();
        documents.set_signature(Which::Initials, vec![1]).unwrap();
        let refuse = |which| {
            let result = documents.set_signature(which, Vec::new());
            assert_eq!(result, Err(DocumentError::Refused));
        };
        mark_saved(&documents);
        refuse(Which::Initials);
        assert!(!is_unsaved(&documents), "the initials aren't used");
        refuse(Which::Signature);
        assert!(is_unsaved(&documents));
        let view = documents.view().unwrap();
        assert!(!view.has_signature && !view.has_initials);

        let id = id(&documents);
        let which = Which::Signature;
        let error = documents.begin_copy(id).err();
        assert_eq!(error, Some(SaveError::NoImage { which }));
        // One that is accepted ends it.
        documents.set_signature(which, vec![2]).unwrap();
        assert_eq!(documents.begin_copy(id).unwrap().images, [[2]]);
    }

    #[test]
    fn signature_outlasts_the_document() {
        let documents = form();
        documents.set_signature(Which::Signature, vec![1]).unwrap();
        documents.set_signature(Which::Initials, vec![2]).unwrap();
        assert_eq!(documents.close(true), (CloseOutcome::Closed, false));
        assert!(documents.view().is_none());

        documents.lock().open = Some(new(Vec::new(), &[]).unwrap());
        let view = documents.view().unwrap();
        assert!(view.has_signature && view.has_initials);
        let state = documents.lock();
        assert_eq!(state.signature.as_deref(), Some([1].as_slice()));
        assert_eq!(state.initials.as_deref(), Some([2].as_slice()));
    }

    #[test]
    fn a_new_signature_changes_a_document_that_uses_it() {
        let place = rect(10.0, 10.0, 50.0, 20.0);
        let by_field = form();
        change(&by_field, "sign", FieldValue::Signature(true)).unwrap();
        let by_item = form();
        let values = placed(&by_item, 1, place, PlacedKind::Signature);
        set(&by_item, values).unwrap();
        let initials = form();
        let values = placed(&initials, 1, place, PlacedKind::Initials);
        set(&initials, values).unwrap();

        for (documents, used, other) in [
            (by_field, Which::Signature, Which::Initials),
            (by_item, Which::Signature, Which::Initials),
            (initials, Which::Initials, Which::Signature),
        ] {
            mark_saved(&documents);
            documents.set_signature(other, vec![1]).unwrap();
            assert!(!is_unsaved(&documents), "{other:?} isn't used");
            documents.set_signature(used, vec![1]).unwrap();
            assert!(is_unsaved(&documents), "{used:?}");
            mark_saved(&documents);
            documents.set_signature(used, vec![1]).unwrap();
            assert!(!is_unsaved(&documents), "the same {used:?}");
            documents.set_signature(used, vec![2]).unwrap();
            assert!(is_unsaved(&documents), "another {used:?}");
        }
    }

    // --------------------------------------------------------------- closing

    #[test]
    fn close_refused_while_unsaved() {
        let documents = unsaved();
        let before = kept(&documents);
        assert_eq!(documents.close(false), (CloseOutcome::Unsaved, false));
        assert!(kept(&documents) == before);

        // One that is saved closes.
        mark_saved(&documents);
        assert_eq!(documents.close(false), (CloseOutcome::Closed, false));
        assert!(documents.view().is_none());
    }

    #[test]
    fn close_forced() {
        let documents = unsaved();
        assert_eq!(documents.close(true), (CloseOutcome::Closed, false));
        assert!(documents.view().is_none());

        // The person wanted to end the app. It is told once.
        let documents = unsaved();
        assert!(!documents.ask_to_close());
        assert_eq!(documents.close(true), (CloseOutcome::Closed, true));
        assert_eq!(documents.close(true), (CloseOutcome::Closed, false));
    }

    #[test]
    fn nothing_closes_while_saving() {
        let documents = form();
        documents.lock().saving = true;
        assert!(!may_close(&documents));
        assert!(!documents.ask_to_close());
        for force in [true, false] {
            assert_eq!(documents.close(force), (CloseOutcome::Saving, false));
            assert!(documents.view().is_some());
            // Without force, the person doesn't want to end the app after all.
            assert_eq!(close_asked(&documents), force);
        }
    }

    #[test]
    fn may_close_follows_the_document() {
        let documents = form();
        assert!(may_close(&documents) && documents.ask_to_close());
        assert!(!close_asked(&documents));
        change(&documents, "name", text("Ada")).unwrap();
        assert!(!may_close(&documents));
        assert!(!close_asked(&documents), "nobody asked yet");
        assert!(!documents.ask_to_close());
        assert!(close_asked(&documents));
        mark_saved(&documents);
        assert!(may_close(&documents) && documents.ask_to_close());
    }

    #[test]
    fn going_on_takes_the_wish_to_end_back() {
        // The person cancelled, and later closes the document only.
        let documents = unsaved();
        assert!(!documents.ask_to_close());
        assert_eq!(documents.close(false), (CloseOutcome::Unsaved, false));
        assert!(!close_asked(&documents));
        assert_eq!(documents.close(true), (CloseOutcome::Closed, false));

        // The person went on working, also if nothing is different.
        let documents = unsaved();
        assert!(!documents.ask_to_close());
        set(&documents, kept(&documents)).unwrap();
        assert!(!close_asked(&documents));

        // Refused values don't take the wish back.
        assert!(!documents.ask_to_close());
        let values = changed(&documents, "unknown", text(""));
        assert_refused(&documents, values, "an unknown group");
        assert!(close_asked(&documents));
    }

    // -------------------------------------------------------- names and texts

    /// `src/api.ts` has the same names.
    #[test]
    fn view_has_fixed_names() {
        let documents = unsaved();
        let place = rect(10.0, 10.5, 50.0, 20.0);
        let note = PlacedKind::Text {
            value: "note".into(),
            multiline: true,
        };
        set(&documents, placed(&documents, 1, place, note)).unwrap();
        documents.set_signature(Which::Signature, vec![1]).unwrap();
        let view = serde_json::to_value(documents.view()).unwrap();

        let field = |group: &str, read_only: bool, rest: serde_json::Value| {
            let mut field = json!({
                "group": group,
                "page": 1,
                "bounds": { "x": 100.0, "y": 100.0, "width": 100.0, "height": 20.0 },
                "readOnly": read_only,
                "required": false,
                "unusable": false,
            });
            let rest = rest.as_object().unwrap().clone();
            field.as_object_mut().unwrap().extend(rest);
            field
        };
        let line = |max_length: Option<u32>| json!({ "kind": "text", "multiline": false, "maxLength": max_length });
        let options = json!([
            { "export": "r", "display": "shown r" },
            { "export": "b", "display": "shown b" },
        ]);
        let list = json!({
            "kind": "choice", "options": options, "combo": true, "multiSelect": false,
        });
        let expected = json!({
            "id": 0,
            "name": "form.pdf",
            "pages": [{ "width": 612.0, "height": 792.0, "rotation": 0 }],
            "fields": [
                field("name", false, line(Some(5))),
                field("number", true, line(None)),
                field("agree", false, json!({ "kind": "checkBox", "onState": "A" })),
                field("agree", false, json!({ "kind": "checkBox", "onState": "B" })),
                field("colour", false, list),
                field("sign", false, json!({ "kind": "signature" })),
                field("stamp", true, json!({ "kind": "signature" })),
            ],
            "values": {
                "fields": {
                    "name": { "kind": "text", "value": "Ada" },
                    "number": { "kind": "text", "value": "17" },
                    "agree": { "kind": "button", "value": "B" },
                    "colour": { "kind": "choice", "value": "other" },
                    "sign": { "kind": "signature", "value": false },
                    "stamp": { "kind": "signature", "value": false },
                },
                "placed": [{
                    "page": 1,
                    "rect": { "x": 10.0, "y": 10.5, "width": 50.0, "height": 20.0 },
                    "kind": { "text": { "value": "note", "multiline": true } },
                }],
            },
            "unsaved": true,
            "unsavedEntries": false,
            "hasSignature": true,
            "hasInitials": false,
        });
        assert_eq!(view, expected);

        // The page sends the values back in the same form.
        let values: Values = serde_json::from_value(expected["values"].clone()).unwrap();
        assert!(values == kept(&documents));
    }

    #[test]
    fn values_have_no_unknown_parts() {
        let read = |fields: serde_json::Value, kind: serde_json::Value| {
            let rect = json!({ "x": 1, "y": 1, "width": 1, "height": 1 });
            let placed = json!([{ "page": 1, "rect": rect, "kind": kind }]);
            let values = json!({ "fields": fields, "placed": placed });
            serde_json::from_value::<Values>(values).is_ok()
        };
        let off = json!({ "a": { "kind": "button", "value": null } });
        for kind in ["check", "signature", "initials"] {
            assert!(read(off.clone(), json!(kind)), "{kind}");
        }
        assert!(!read(off, json!("other")));
        for fields in [
            json!({ "a": { "kind": "button", "value": null, "more": 1 } }),
            json!({ "a": { "kind": "other", "value": null } }),
            json!({ "a": { "kind": "text", "value": null } }),
        ] {
            assert!(!read(fields.clone(), json!("check")), "{fields}");
        }
        let more = json!({ "fields": {}, "placed": [], "more": 1 });
        assert!(serde_json::from_value::<Values>(more).is_err());
    }

    /// The log and the page get nothing but the name.
    #[test]
    fn errors_have_fixed_names() {
        for (error, name, kind) in [
            (DocumentError::Password, "Password", "password"),
            (DocumentError::Signed, "Signed", "signed"),
            (DocumentError::Damaged, "Damaged", "damaged"),
            (DocumentError::TooLarge, "TooLarge", "tooLarge"),
            (DocumentError::TooComplex, "TooComplex", "tooComplex"),
            (DocumentError::Layers, "Layers", "layers"),
            (DocumentError::CannotDraw, "CannotDraw", "cannotDraw"),
            (DocumentError::Unreadable, "Unreadable", "unreadable"),
            (DocumentError::Crashed, "Crashed", "crashed"),
            (DocumentError::NoDocument, "NoDocument", "noDocument"),
            (DocumentError::Refused, "Refused", "refused"),
            (DocumentError::Updating, "Updating", "updating"),
        ] {
            assert_eq!(error.to_string(), name);
            let json = serde_json::to_value(error).unwrap();
            assert_eq!(json, json!({ "kind": kind }));
        }
    }

    #[test]
    fn each_reason_has_its_error() {
        for (reason, expected) in [
            (Reason::Password, DocumentError::Password),
            (Reason::Signed, DocumentError::Signed),
            (Reason::Damaged, DocumentError::Damaged),
            (Reason::TooLarge, DocumentError::TooLarge),
            (Reason::TooComplex, DocumentError::TooComplex),
            (Reason::Layers, DocumentError::Layers),
            (Reason::CannotDraw, DocumentError::CannotDraw),
            (Reason::Unusable { item: 0 }, DocumentError::Crashed),
        ] {
            let failure = WorkerFailure::Refused(reason);
            assert_eq!(DocumentError::from(failure), expected);
        }
        let crashed = DocumentError::from(WorkerFailure::Crashed);
        assert_eq!(crashed, DocumentError::Crashed);
    }

    #[test]
    fn document_debug_shows_no_content() {
        const SECRET: &str = "secret-value-1";
        let documents = with(vec![
            field(SECRET, line(None), Some(SECRET)),
            field("box", check_box(SECRET, true), None),
            field("list", list(&[SECRET]), Some(SECRET)),
        ]);
        let note = PlacedKind::Text {
            value: SECRET.into(),
            multiline: false,
        };
        let values = placed(&documents, 1, rect(1.0, 1.0, 9.0, 9.0), note);
        set(&documents, values.clone()).unwrap();
        let png = SECRET.as_bytes().to_vec();
        documents.set_signature(Which::Signature, png).unwrap();
        documents.lock().open.as_mut().unwrap().name = SECRET.into();

        let (fields, items) = (values.fields.values(), &values.placed);
        let shown = format!("{documents:?} {values:?} {fields:?} {items:?}");
        assert!(!shown.contains(SECRET), "{shown}");
        // Nor as numbers: these are the first two bytes.
        assert!(!shown.contains("115, 101"), "{shown}");
        // It shows the size of the image.
        assert!(shown.contains("signature: Some(14)"), "{shown}");
    }
}

#[cfg(test)]
mod send_tests {
    use super::{
        tests::{form, id, is_unsaved, unsaved},
        *,
    };
    use serde_json::json;
    fn entries() -> Entries {
        serde_json::from_value(json!({"signers":[{"name":"A","email":"a@example.org","fields":[{"page":1,"x":1,"y":2,"kind":"signature"}]}],"inOrder":false,"subject":"private","message":""})).unwrap()
    }
    #[test]
    fn marks_and_guard() {
        let d = unsaved();
        let n = id(&d);
        assert_eq!(
            json!(d.entries(n).unwrap()),
            json!({"revision":0,"entries":null,"unsaved":false,"sent":false})
        );
        d.edit_entries(n, Some((1, entries()))).unwrap();
        assert!(!format!("{d:?}").contains("private"));
        let sending = d.hold_send().unwrap();
        assert!(d.hold_send().is_err());
        let copy = d.begin_copy(n).unwrap();
        copy.mark_saved();
        assert_eq!(d.close(true).0, CloseOutcome::Saving);
        assert!(d.edit_entries(n, None).is_err());
        assert!(!d.hold());
        drop(copy);
        assert_eq!(d.close(true).0, CloseOutcome::Saving);
        drop(sending);
        assert!(is_unsaved(&d) && !d.hold() && !d.may_open().unwrap() && !d.ask_to_close());
        let view = d.view().unwrap();
        assert!(!view.unsaved && view.unsaved_entries);
        assert_eq!(d.close(false).0, CloseOutcome::Unsaved);
        d.sent((n + 1, 1));
        d.sent((n, 2));
        assert!(is_unsaved(&d));
        d.sent((n, 1));
        assert!(!is_unsaved(&d));
        assert!(matches!(d.for_send(n, 1), Err(ServerError::AlreadySent)));
        assert!(d.edit_entries(n, Some((1, entries()))).is_err());
        d.edit_entries(n, Some((2, entries()))).unwrap();
        d.sent((n, 1));
        assert!(is_unsaved(&d));
        d.edit_entries(n, None).unwrap();
        let after = d.entries(n).unwrap();
        assert!(after.revision == 2 && after.entries.is_none() && !after.unsaved);
        assert!(d.hold());
        assert_eq!(
            d.edit_entries(n, Some((3, entries()))),
            Err(ServerError::Updating)
        );
    }
    #[test]
    fn sending_keeps_document_mark() {
        let d = unsaved();
        let n = id(&d);
        d.edit_entries(n, Some((1, entries()))).unwrap();
        d.sent((n, 1));
        assert!(is_unsaved(&d) && !d.hold() && !d.may_open().unwrap());
        assert_eq!(
            json!(d.entries(n).unwrap()),
            json!({"revision":1,"entries":entries(),"unsaved":false,"sent":true})
        );
    }
    #[test]
    fn checked_write_sees_files_opened_during_download() {
        let d = form();
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.pdf");
        std::fs::write(&target, b"before").unwrap();
        let write = |key, cancel| save::write_checked(&d, &target, b"after", |_, _| key, || cancel);
        let opening = d.begin_opening(Handle::from_path(&target).unwrap());
        assert_eq!(write(false, false), Err(SaveError::IsOriginal));
        drop(opening);
        assert_eq!(write(true, false), Err(SaveError::IsKeyFile));
        assert_eq!(write(false, true), Ok(false));
        assert_eq!(std::fs::read(&target).unwrap(), b"before");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        d.close(true);
        assert_eq!(write(false, false), Ok(true));
    }
}
