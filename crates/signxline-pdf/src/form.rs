//! Reads AcroForm fields, and finds signatures. No field may be missing without
//! an error because something before it in a list is damaged.

use std::collections::HashMap;
use std::fmt;

use hayro_syntax::Pdf;
use hayro_syntax::object::{self, Array, Dict, FromBytes, MaybeRef, Name, ObjRef, Object};
use hayro_syntax::xref::XRef;

use crate::geometry::Frame;
use crate::{PdfError, Point, Rect};

/// How many parents of a widget are looked at.
const MAX_PARENTS: usize = 32;

/// What an option or a selected choice counts against the text limit, besides
/// its text. A list of empty ones takes memory too.
const ITEM_BYTES: usize = 16;

/// A form field at one of its places. A field that is shown several times, such
/// as a radio group, has one entry for each.
#[derive(Clone, PartialEq)]
pub struct FormField {
    /// The names of the field and its parents from the outermost one, joined
    /// with ".". Empty if none of them has a name.
    pub name: String,
    pub tooltip: Option<String>,
    pub kind: FieldKind,
    /// Starts at 1.
    pub page: u32,
    pub bounds: Rect,
    /// For a check box or a radio button, the name of the state that is on.
    /// Selected choices are export values, joined with newlines.
    pub value: Option<String>,
    /// Like `value`.
    pub default_value: Option<String>,
    pub read_only: bool,
    pub required: bool,
    /// Not shown on the screen.
    pub hidden: bool,
}

/// The type of a form field, and what only that type has.
#[derive(Clone, PartialEq)]
pub enum FieldKind {
    Text {
        multiline: bool,
        max_length: Option<u32>,
    },
    CheckBox {
        /// The name of the state in which the box is ticked. Empty if the
        /// document doesn't say.
        on_state: String,
        checked: bool,
    },
    Radio {
        /// Tells the buttons of a group apart. Empty if the document doesn't
        /// say.
        on_state: String,
        checked: bool,
    },
    Choice {
        options: Vec<ChoiceOption>,
        combo: bool,
        multi_select: bool,
    },
    PushButton,
    Signature {
        signed: bool,
    },
}

/// An entry of a choice field.
#[derive(Clone, PartialEq, Eq)]
pub struct ChoiceOption {
    /// What the field's value is when this is selected.
    pub export: String,
    /// What is shown.
    pub display: String,
}

/// Leaves out all text, so that what someone typed can't end up in a log.
impl fmt::Debug for FormField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FormField")
            .field("kind", &self.kind)
            .field("page", &self.page)
            .field("bounds", &self.bounds)
            .field("read_only", &self.read_only)
            .field("required", &self.required)
            .field("hidden", &self.hidden)
            .finish_non_exhaustive()
    }
}

/// Leaves out the names of the states, and shows only how many options there
/// are.
impl fmt::Debug for FieldKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FieldKind::Text {
                multiline,
                max_length,
            } => f
                .debug_struct("Text")
                .field("multiline", multiline)
                .field("max_length", max_length)
                .finish(),
            FieldKind::CheckBox { checked, .. } => f
                .debug_struct("CheckBox")
                .field("checked", checked)
                .finish_non_exhaustive(),
            FieldKind::Radio { checked, .. } => f
                .debug_struct("Radio")
                .field("checked", checked)
                .finish_non_exhaustive(),
            FieldKind::Choice {
                options,
                combo,
                multi_select,
            } => f
                .debug_struct("Choice")
                .field("options", &options.len())
                .field("combo", combo)
                .field("multi_select", multi_select)
                .finish(),
            FieldKind::PushButton => f.write_str("PushButton"),
            FieldKind::Signature { signed } => {
                f.debug_struct("Signature").field("signed", signed).finish()
            }
        }
    }
}

/// Leaves out the text.
impl fmt::Debug for ChoiceOption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChoiceOption").finish_non_exhaustive()
    }
}

/// What may be read from the form of one document, or from its page tree, which
/// uses only the last two. The limits don't bound the
/// memory: a stream is decoded in full before its text is counted, and a small
/// one can decode to far more than a limit.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) widgets: usize,
    /// All text in UTF-8. Text that several fields inherit counts for each.
    pub(crate) text_bytes: usize,
    /// The bytes of the lists that are read, as they are in the file. A list
    /// that is read several times counts each time.
    pub(crate) list_bytes: usize,
    /// About how many bytes are parsed for the objects that are read: the
    /// annotations, their parents, their entries and what list items refer to, or
    /// the pages, the nodes above them and their lists.
    /// hayro parses an object again for each use, so one that many widgets or
    /// lists refer to counts each time. Only a dictionary that is referred to
    /// as a parent is kept and counts once, but its entries count for each widget.
    /// What can't be read doesn't count, because hayro doesn't say how long it is,
    /// except for the dictionary of a stream without an end.
    /// Nor does what hayro looks up by itself. What counts once can be parsed up to
    /// three times, because it is looked up as a dictionary first.
    pub(crate) object_bytes: usize,
    /// About how many bytes hayro searches for the ends of streams. It does so
    /// each time it reads a stream whose length is wrong, and to the end of the
    /// file if there is no end. A lookup that finds nothing counts as a small part
    /// of the limit: hayro can have searched a damaged object stream for it, and
    /// doesn't say so. It can also have decoded one, which takes much longer and
    /// isn't measured. White space and comments around other objects don't count,
    /// though hayro skips them each time. A limit for these would not bound the
    /// time: hayro does the same when it opens a file, where nothing can count it.
    pub(crate) searched_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            widgets: 100_000,
            text_bytes: 16 * 1024 * 1024,
            list_bytes: 64 * 1024 * 1024,
            object_bytes: 128 * 1024 * 1024,
            // Searching is much faster than parsing.
            searched_bytes: 1024 * 1024 * 1024,
        }
    }
}

/// Returns the fields in page order, and on a page in the order of its
/// annotations, or `TooComplex` when there is more than the limits allow. The
/// result is never cut short.
pub(crate) fn read(pdf: &Pdf, limits: Limits) -> Result<Vec<FormField>, PdfError> {
    let mut reader = Reader {
        left: limits,
        tree: FieldTree::new(pdf, limits),
    };
    let mut fields = Vec::new();
    for (number, page) in (1..).zip(pdf.pages().iter()) {
        // As in `FieldTree::own`. Many pages can refer to the same stream.
        let as_dict = page.raw().get::<Dict<'_>>("Annots");
        let Some(annotations) = annotations(reader.tree.xref, page.raw())? else {
            let parsed = parsed_bytes_of_either(as_dict.as_ref(), None);
            reader.tree.charge(parsed)?;
            let is_lost = page.raw().get_ref("Annots").is_some();
            reader.tree.charge_search(as_dict.as_ref(), None, is_lost)?;
            continue;
        };
        // Before the walk, which also passes over what isn't a widget.
        reader.check_list(&annotations)?;
        let frame = Frame::new(page)?;
        for item in annotations.raw_iter() {
            let Some((id, widget)) = reader.tree.widget(item)? else {
                continue;
            };
            let widgets = reader.left.widgets.checked_sub(1);
            reader.left.widgets = widgets.ok_or(PdfError::TooComplex)?;
            let chain = reader.tree.chain(id, widget)?;
            fields.extend(reader.field(&chain, number, frame)?);
        }
    }
    Ok(fields)
}

/// The annotations of a page. No entry, `null` and a reference to an object
/// that doesn't exist or is `null` mean none (ISO 32000-2, 7.3.10). Anything
/// else that isn't an array is an error, or the fields of the page would be
/// lost without one, or stay in a file that is written without them. A
/// reference to an object that can't be read means none too: hayro returns the
/// same for it as for a missing one.
pub(crate) fn annotations<'a>(
    xref: &'a XRef,
    page: &Dict<'a>,
) -> Result<Option<Array<'a>>, PdfError> {
    if !page.contains_key("Annots") {
        return Ok(None);
    }
    let entry = page.get_raw::<Object<'a>>("Annots");
    let value = match entry.ok_or(PdfError::Malformed)? {
        MaybeRef::Ref(id) => xref.get::<Object<'a>>(id.into()),
        MaybeRef::NotRef(object) => Some(object),
    };
    match value {
        None | Some(Object::Null(_)) => Ok(None),
        Some(Object::Array(annotations)) => Ok(Some(annotations)),
        Some(_) => Err(PdfError::Malformed),
    }
}

/// Whether any object of the file is a signature. The tree of fields isn't
/// followed: it can be damaged or lack the field, and a missed signature would
/// be broken without a warning. A signature that nothing refers to any more
/// counts too.
pub(crate) fn has_signatures(pdf: &Pdf) -> bool {
    // hayro repairs its list of objects when it meets a wrong offset, but the
    // running scan still uses the old list. So what the repair found is only
    // seen by a second scan.
    let scan = || pdf.objects().into_iter().any(holds_signature);
    scan() || scan()
}

/// Looks at an object and at everything written directly inside it.
fn holds_signature(object: Object<'_>) -> bool {
    let mut pending = vec![object];
    while let Some(object) = pending.pop() {
        let dict = match object {
            Object::Dict(dict) => dict,
            Object::Stream(stream) => stream.dict().clone(),
            Object::Array(array) => {
                pending.extend(array.raw_iter().filter_map(direct));
                continue;
            }
            _ => continue,
        };
        if is_signature(&dict) || is_signed_field(&dict) {
            return true;
        }
        pending.extend(dict.entries().filter_map(|(_, value)| direct(value)));
    }
    false
}

fn direct(item: MaybeRef<Object<'_>>) -> Option<Object<'_>> {
    match item {
        MaybeRef::NotRef(object) => Some(object),
        MaybeRef::Ref(_) => None,
    }
}

/// `/Type` is optional in a signature, and `/ByteRange` is in all but very old
/// ones.
fn is_signature(dict: &Dict<'_>) -> bool {
    let has_type = matches!(
        own(dict, "Type"),
        Some(Object::Name(name)) if matches!(name.as_str(), "Sig" | "DocTimeStamp")
    );
    has_type || dict.contains_key("ByteRange")
}

/// Only a signature field has a dictionary as its value. The type isn't looked
/// at, because it can be inherited.
fn is_signed_field(dict: &Dict<'_>) -> bool {
    let is_field = ["FT", "T", "Kids", "Parent"]
        .iter()
        .any(|key| dict.contains_key(key));
    is_field && matches!(own(dict, "V"), Some(Object::Dict(_)))
}

/// The entry of a dictionary. `null` is the same as no entry.
fn own<'a>(dict: &Dict<'a>, key: &str) -> Option<Object<'a>> {
    let value = dict.get::<Object<'a>>(key);
    value.filter(|value| !matches!(value, Object::Null(_)))
}

/// The bits of a flags entry.
fn flags(value: Option<Object<'_>>) -> u32 {
    let number = value.and_then(Object::into_number);
    number.map_or(0, |number| number.as_i64() as u32)
}

/// Whether a bit is set. As in ISO 32000, the lowest one is bit 1.
fn has_bit(flags: u32, bit: u32) -> bool {
    flags & (1 << (bit - 1)) != 0
}

/// hayro ends an array without an error at an item that is damaged in certain
/// ways, and the items after it are lost. A copy with a mark at its end shows
/// whether the end is reached.
pub(crate) fn check_complete(array: &Array<'_>) -> Result<(), PdfError> {
    const MARK: &[u8] = b"SignxlineEnd";
    let copy = [b"[", array.data(), b"\n/", MARK, b"]"].concat();
    let copy = Array::from_bytes(&copy).ok_or(PdfError::Malformed)?;
    match copy.raw_iter().last() {
        Some(MaybeRef::NotRef(Object::Name(name))) if *name == *MARK => Ok(()),
        _ => Err(PdfError::Malformed),
    }
}

/// About how many bytes of this object are parsed to read it. The data of a
/// stream doesn't count here, but as searched, and as text if it is used. Numbers
/// and the like are nearly always too short to count.
fn parsed_bytes(object: &Object<'_>) -> usize {
    match object {
        Object::Dict(dict) => dict.data().len(),
        Object::Array(array) => array.data().len(),
        Object::Stream(stream) => stream.dict().data().len(),
        Object::String(text) => text.as_bytes().len(),
        Object::Name(name) => name.len(),
        _ => 0,
    }
}

/// The same for an object that was looked up as a dictionary too. Only that gives
/// something for a stream without an end.
fn parsed_bytes_of_either(dict: Option<&Dict<'_>>, object: Option<&Object<'_>>) -> usize {
    match (object, dict) {
        (Some(object), _) => parsed_bytes(object),
        (None, Some(dict)) => dict.data().len(),
        (None, None) => 0,
    }
}

/// The data of a stream and all that follows it, if a stream goes on here after
/// its dictionary.
fn stream_after(mut bytes: &[u8]) -> Option<&[u8]> {
    loop {
        bytes = &bytes[white_space(bytes)..];
        if !bytes.starts_with(b"%") {
            break;
        }
        let end = bytes.iter().position(|byte| matches!(byte, b'\n' | b'\r'));
        bytes = &bytes[end?..];
    }
    let data = bytes.strip_prefix(b"stream")?;
    let after_line = [b"\n".as_slice(), b"\r\n", b"\r"]
        .iter()
        .find_map(|line_end| data.strip_prefix(*line_end));
    Some(after_line.unwrap_or(data))
}

/// How many bytes of white space the bytes start with.
pub(crate) fn white_space(bytes: &[u8]) -> usize {
    let is_other = |byte: &u8| !matches!(byte, b'\0' | b'\t' | b'\n' | 0x0C | b'\r' | b' ');
    bytes.iter().position(is_other).unwrap_or(bytes.len())
}

/// How many bytes hayro searches for the end of a stream with this length, up to
/// about `most`. `data` goes on after the stream.
fn searched_bytes(data: &[u8], length: Option<u32>, most: usize) -> usize {
    const END: &[u8] = b"endstream";
    let mut searched = 0;
    if let Some(rest) = length.and_then(|length| data.get(length as usize..)) {
        searched = white_space(rest);
        if rest[searched..].starts_with(END) {
            return searched;
        }
    }
    // Enough to be over the limit. This is slower than hayro's own search, but
    // the limit is for both.
    let data = &data[..data.len().min(most.saturating_add(END.len()))];
    let end = data.windows(END.len()).position(|window| window == END);
    searched + end.unwrap_or(data.len())
}

/// Reads the objects of the form and of the page tree, and follows widgets to their
/// parents.
pub(crate) struct FieldTree<'a> {
    xref: &'a XRef,
    file: &'a [u8],
    /// What is left of `Limits::object_bytes`.
    left: usize,
    search_limit: usize,
    /// What is left of `Limits::searched_bytes`.
    left_to_search: usize,
    /// Many widgets can share a parent with a long list of kids.
    parents: HashMap<ObjRef, Dict<'a>>,
}

impl<'a> FieldTree<'a> {
    pub(crate) fn new(pdf: &'a Pdf, limits: Limits) -> Self {
        FieldTree {
            xref: pdf.xref(),
            file: pdf.data().as_ref(),
            left: limits.object_bytes,
            search_limit: limits.searched_bytes,
            left_to_search: limits.searched_bytes,
            parents: HashMap::new(),
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), PdfError> {
        self.left = self.left.checked_sub(bytes).ok_or(PdfError::TooComplex)?;
        Ok(())
    }

    /// Counts what hayro searched to look up an object. `dict` is what it gives for
    /// the same object when it is asked for a dictionary, also if that belongs to a
    /// stream without an end. `is_lost` says that there is something to look up, but
    /// nothing was found.
    fn charge_search(
        &mut self,
        dict: Option<&Dict<'a>>,
        object: Option<&Object<'a>>,
        is_lost: bool,
    ) -> Result<(), PdfError> {
        // Only a few of the first are accepted, but more of the second than a
        // document can need.
        let (unknown, lost) = (self.search_limit / 16 + 1, self.search_limit / 100_000 + 1);
        let bytes = match dict {
            Some(dict) if self.file.as_ptr_range().contains(&dict.data().as_ptr()) => {
                let end = dict.data().as_ptr_range().end.addr();
                let start = end - self.file.as_ptr().addr();
                match stream_after(&self.file[start..]) {
                    Some(data) => {
                        let length = dict.get::<u32>("Length");
                        let skipped = self.file.len() - start - data.len();
                        let searched = searched_bytes(data, length, self.left_to_search);
                        let length_lost = if length.is_none() { lost } else { 0 };
                        skipped + searched + length_lost
                    }
                    None => 0,
                }
            }
            // It is in an object stream, where no stream may be. How long that one
            // is isn't known.
            Some(_) if matches!(object, None | Some(Object::Stream(_))) => unknown,
            None if is_lost => lost,
            _ => 0,
        };
        let left = self.left_to_search.checked_sub(bytes);
        self.left_to_search = left.ok_or(PdfError::TooComplex)?;
        Ok(())
    }

    /// An item of an array, with `None` for a reference that leads nowhere. An
    /// item that is written in the array counts with it.
    pub(crate) fn item(
        &mut self,
        item: MaybeRef<Object<'a>>,
    ) -> Result<Option<Object<'a>>, PdfError> {
        let id = match item {
            MaybeRef::Ref(id) => id,
            MaybeRef::NotRef(object) => return Ok(Some(object)),
        };
        // First, so that a wrong offset is noticed here too.
        let dict = self.xref.get::<Dict<'a>>(id.into());
        let object = self.xref.get::<Object<'a>>(id.into());
        self.charge(parsed_bytes_of_either(dict.as_ref(), object.as_ref()))?;
        self.charge_search(dict.as_ref(), object.as_ref(), object.is_none())?;
        Ok(object)
    }

    /// The dictionary that a reference leads to. It is read as one and not as any
    /// object: hayro then also gives the dictionary of a damaged stream.
    pub(crate) fn dict(&mut self, id: ObjRef) -> Result<Option<Dict<'a>>, PdfError> {
        let dict = self.xref.get::<Dict<'a>>(id.into());
        self.charge(dict.as_ref().map_or(0, |dict| dict.data().len()))?;
        Ok(dict)
    }

    /// Like `dict`, but returns an object of another type too. Looking for one can
    /// still find a dictionary. If a wrong offset leads to another object that
    /// isn't one, hayro only notices the wrong number, and repairs its list of
    /// objects, when it reads any type of object. Later reads use the repaired list
    /// too, as after any other repair. It can hold an older version of an object
    /// that was updated in a stream.
    pub(crate) fn dict_or_other(&mut self, id: ObjRef) -> Result<Option<Object<'a>>, PdfError> {
        match self.dict(id)? {
            Some(dict) => Ok(Some(Object::Dict(dict))),
            None => self.item(MaybeRef::Ref(id)),
        }
    }

    /// Like `own`, for an entry that must be a dictionary. Like `dict_or_other`, it
    /// looks for any object when there is no dictionary.
    fn own_dict(&mut self, dict: &Dict<'a>, key: &str) -> Result<Option<Dict<'a>>, PdfError> {
        if let Some(entry) = dict.get::<Dict<'a>>(key) {
            self.charge(entry.data().len())?;
            return Ok(Some(entry));
        }
        Ok(match self.own(dict, key)? {
            Some(Object::Dict(entry)) => Some(entry),
            Some(Object::Stream(stream)) => Some(stream.dict().clone()),
            _ => None,
        })
    }

    /// The entry of a dictionary. One that is written in the dictionary is parsed
    /// each time too, so it counts like one that is referred to.
    pub(crate) fn own(
        &mut self,
        dict: &Dict<'a>,
        key: &str,
    ) -> Result<Option<Object<'a>>, PdfError> {
        // First, so that a wrong offset is noticed here too.
        let as_dict = dict.get::<Dict<'a>>(key);
        let entry = dict.get::<Object<'a>>(key);
        self.charge(parsed_bytes_of_either(as_dict.as_ref(), entry.as_ref()))?;
        let is_lost = entry.is_none() && dict.contains_key(key);
        self.charge_search(as_dict.as_ref(), entry.as_ref(), is_lost)?;
        Ok(entry.filter(|entry| !matches!(entry, Object::Null(_))))
    }

    /// hayro looks these entries of a stream up to decrypt and decode it. So each
    /// thing in them can make it search, and it does so a few times.
    fn charge_filters(&mut self, stream: &Dict<'a>) -> Result<(), PdfError> {
        for key in ["Type", "F", "Filter", "DP", "DecodeParms"] {
            let mut params = Vec::new();
            if let Some(Object::Array(items)) = self.own(stream, key)? {
                for item in items.raw_iter() {
                    params.extend(self.item(item)?.and_then(Object::into_dict));
                }
            } else {
                // As hayro does. It also gives the dictionary of a stream, even if
                // that has no end.
                params.extend(stream.get::<Dict<'a>>(key));
            }
            for params in params {
                for name in params.keys() {
                    self.own(&params, name.as_str())?;
                }
            }
        }
        Ok(())
    }

    /// The entry of the widget, or of the nearest parent that has one.
    fn inherited(&mut self, chain: &[Dict<'a>], key: &str) -> Result<Option<Object<'a>>, PdfError> {
        for field in chain {
            if let Some(value) = self.own(field, key)? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    /// Returns `None` for an item that isn't a widget. Another list is an error,
    /// or a widget in it would be missing without one. So is a number, a name or a
    /// string that is written in the list. One that can't be read is
    /// passed over: hayro returns the same for it as for a missing object.
    fn widget(
        &mut self,
        item: MaybeRef<Object<'a>>,
    ) -> Result<Option<(Option<ObjRef>, Dict<'a>)>, PdfError> {
        let id = item.as_obj_ref();
        let object = match id {
            Some(id) => self.dict_or_other(id)?,
            None => self.item(item)?,
        };
        let widget = match object {
            Some(Object::Dict(dict)) => dict,
            Some(Object::Stream(stream)) if id.is_some() => stream.dict().clone(),
            // A stream can't be written in a list, and can hide items after it.
            Some(Object::Array(_) | Object::Stream(_)) => return Err(PdfError::Malformed),
            // A damaged reference is read as numbers.
            Some(Object::Number(_) | Object::Name(_) | Object::String(_)) if id.is_none() => {
                return Err(PdfError::Malformed);
            }
            _ => return Ok(None),
        };
        // Read as any object, so that a wrong offset is noticed.
        let is_widget = matches!(
            self.own(&widget, "Subtype")?,
            Some(Object::Name(subtype)) if subtype.as_str() == "Widget"
        );
        Ok(is_widget.then_some((id, widget)))
    }

    /// The widget and its parents, nearest first. Ends at a cycle.
    fn chain(&mut self, id: Option<ObjRef>, widget: Dict<'a>) -> Result<Vec<Dict<'a>>, PdfError> {
        let mut seen: Vec<ObjRef> = id.into_iter().collect();
        let mut chain = vec![widget];
        while let Some(field) = chain.last()
            && chain.len() <= MAX_PARENTS
        {
            let parent = match field.get_ref("Parent") {
                Some(id) if seen.contains(&id) => None,
                Some(id) => {
                    seen.push(id);
                    self.parent(id)?
                }
                None => self.own_dict(field, "Parent")?,
            };
            let Some(parent) = parent else {
                break;
            };
            chain.push(parent);
        }
        Ok(chain)
    }

    /// One that isn't found is looked for again the next time, because hayro can
    /// have repaired its list of objects by then.
    fn parent(&mut self, id: ObjRef) -> Result<Option<Dict<'a>>, PdfError> {
        if let Some(parent) = self.parents.get(&id) {
            return Ok(Some(parent.clone()));
        }
        let parent = match self.dict_or_other(id)? {
            Some(Object::Dict(dict)) => dict,
            Some(Object::Stream(stream)) => stream.dict().clone(),
            _ => return Ok(None),
        };
        self.parents.insert(id, parent.clone());
        Ok(Some(parent))
    }

    /// The first state in the normal appearance of a button that isn't `Off`.
    fn first_on_state(&mut self, widget: &Dict<'a>) -> Result<Option<Vec<u8>>, PdfError> {
        let Some(appearance) = self.own_dict(widget, "AP")? else {
            return Ok(None);
        };
        match self.own(&appearance, "N")? {
            Some(Object::Dict(states)) => Ok(first_on_state(&states)),
            _ => Ok(None),
        }
    }
}

struct Reader<'a> {
    /// What is left of the document's limits.
    left: Limits,
    tree: FieldTree<'a>,
}

impl<'a> Reader<'a> {
    /// Returns `None` for a widget without a known type or a usable position.
    fn field(
        &mut self,
        chain: &[Dict<'a>],
        page: u32,
        frame: Frame,
    ) -> Result<Option<FormField>, PdfError> {
        let widget = &chain[0];
        let place = self.tree.own(widget, "Rect")?;
        if let Some(Object::Array(corners)) = &place {
            // `bounds` reads numbers only. Reading any object first makes hayro
            // notice a wrong offset.
            for item in corners.raw_iter().take(4) {
                self.tree.item(item)?;
            }
        }
        let Some(bounds) = place.and_then(|place| bounds(place, frame)) else {
            return Ok(None);
        };
        let Some(Object::Name(field_type)) = self.tree.inherited(chain, "FT")? else {
            return Ok(None);
        };
        let field_flags = flags(self.tree.inherited(chain, "Ff")?);
        let value = self.tree.inherited(chain, "V")?;
        let kind = match field_type.as_str() {
            "Tx" => FieldKind::Text {
                multiline: has_bit(field_flags, 13),
                max_length: self
                    .tree
                    .inherited(chain, "MaxLen")?
                    .and_then(Object::into_number)
                    .and_then(|length| u32::try_from(length.as_i64()).ok()),
            },
            "Btn" if has_bit(field_flags, 17) => FieldKind::PushButton,
            "Btn" => self.button(widget, has_bit(field_flags, 16), value.as_ref())?,
            "Ch" => FieldKind::Choice {
                options: {
                    let options = self.tree.inherited(chain, "Opt")?;
                    self.options(options)?
                },
                combo: has_bit(field_flags, 18),
                multi_select: has_bit(field_flags, 22),
            },
            "Sig" => FieldKind::Signature {
                signed: matches!(value, Some(Object::Dict(_))),
            },
            _ => return Ok(None),
        };
        let (value, default_value) = match kind {
            FieldKind::PushButton | FieldKind::Signature { .. } => (None, None),
            _ => {
                let value = self.value(value)?;
                let default_value = self.tree.inherited(chain, "DV")?;
                (value, self.value(default_value)?)
            }
        };
        let (name, tooltip) = self.name_and_tooltip(chain)?;
        let widget_flags = flags(self.tree.own(widget, "F")?);
        Ok(Some(FormField {
            name,
            tooltip,
            kind,
            page,
            bounds,
            value,
            default_value,
            read_only: has_bit(field_flags, 1),
            required: has_bit(field_flags, 2),
            // Hidden and NoView.
            hidden: has_bit(widget_flags, 2) || has_bit(widget_flags, 6),
        }))
    }

    /// A widget without a name is a part of the nearest parent that has one, so
    /// the tooltip is looked for up to there. A tooltip isn't inherited.
    fn name_and_tooltip(
        &mut self,
        chain: &[Dict<'a>],
    ) -> Result<(String, Option<String>), PdfError> {
        let mut tooltip = None;
        let mut parts = Vec::new();
        for field in chain {
            if parts.is_empty() && tooltip.is_none() {
                let text = self.tree.own(field, "TU")?;
                tooltip = self.text(text)?;
            }
            let part = self.tree.own(field, "T")?;
            let part = self.text(part)?;
            if let Some(part) = part.filter(|part| !part.is_empty()) {
                if !parts.is_empty() {
                    self.charge(1)?;
                }
                parts.push(part);
            }
        }
        parts.reverse();
        Ok((parts.join("."), tooltip))
    }

    /// A check box or a radio button. A missing `/AS` is replaced by the
    /// field's value.
    fn button(
        &mut self,
        widget: &Dict<'a>,
        radio: bool,
        value: Option<&Object<'a>>,
    ) -> Result<FieldKind, PdfError> {
        let shown = self.tree.own(widget, "AS")?;
        let shown = shown.as_ref().and_then(state);
        let value = value.and_then(state);
        let is_on = |state: &&[u8]| **state != *b"Off";
        let on_state = self.tree.first_on_state(widget)?;
        let on_state = on_state
            .or_else(|| shown.filter(is_on).map(<[u8]>::to_vec))
            // The value of a radio group says nothing about a single button.
            .or_else(|| {
                let value = value.filter(|_| !radio);
                value.filter(is_on).map(<[u8]>::to_vec)
            })
            .unwrap_or_default();
        let checked = !on_state.is_empty() && shown.or(value) == Some(on_state.as_slice());
        let on_state = self.name(&on_state)?;
        Ok(if radio {
            FieldKind::Radio { on_state, checked }
        } else {
            FieldKind::CheckBox { on_state, checked }
        })
    }

    /// Each option is a string, or an array of the export value and the text
    /// that is shown. Anything else is left out.
    fn options(&mut self, options: Option<Object<'a>>) -> Result<Vec<ChoiceOption>, PdfError> {
        let mut read = Vec::new();
        let Some(Object::Array(options)) = options else {
            return Ok(read);
        };
        for option in options.raw_iter() {
            self.charge(ITEM_BYTES)?;
            let (export, display) = match self.tree.item(option)? {
                Some(Object::Array(pair)) => {
                    let mut pair = pair.raw_iter();
                    let mut next = || pair.next().map(|item| self.tree.item(item)).transpose();
                    (next()?.flatten(), next()?.flatten())
                }
                option => (option, None),
            };
            let Some(export) = self.text(export)? else {
                continue;
            };
            let display = match self.text(display)? {
                Some(display) => display,
                None => {
                    self.charge(export.len())?;
                    export.clone()
                }
            };
            read.push(ChoiceOption { export, display });
        }
        self.check_list(&options)?;
        Ok(read)
    }

    /// A text, the name of a state, or an array of selected choices.
    fn value(&mut self, value: Option<Object<'a>>) -> Result<Option<String>, PdfError> {
        let Some(Object::Array(selected)) = value else {
            return self.text(value);
        };
        let mut lines = Vec::new();
        for item in selected.raw_iter() {
            self.charge(ITEM_BYTES)?;
            let item = self.tree.item(item)?;
            lines.extend(self.text(item)?);
        }
        self.check_list(&selected)?;
        Ok((!lines.is_empty()).then(|| lines.join("\n")))
    }

    /// The text of a string, a stream or a name.
    fn text(&mut self, object: Option<Object<'a>>) -> Result<Option<String>, PdfError> {
        match object {
            Some(Object::String(text)) => self.decode(&text).map(Some),
            Some(Object::Stream(stream)) => {
                // First, because `raw_data` already needs the filters.
                self.tree.charge_filters(stream.dict())?;
                // Also when it can't be decoded, or it could be tried again for
                // each widget. hayro can't stop at a size, so the decoded text
                // is counted only once all of it is in memory.
                self.charge(stream.raw_data().len())?;
                match stream.decoded_data() {
                    Ok(text) => self.decode(&text).map(Some),
                    Err(_) => Ok(None),
                }
            }
            Some(Object::Name(name)) => self.name(&name).map(Some),
            _ => Ok(None),
        }
    }

    fn decode(&mut self, bytes: &[u8]) -> Result<String, PdfError> {
        // Text is at least this long without its byte order mark, unless it has
        // language codes, which are skipped. They count too, or a long string
        // of them could be read again for each widget.
        let least = bytes.len().saturating_sub(3) / 2;
        if least > self.left.text_bytes {
            return Err(PdfError::TooComplex);
        }
        let text = decode_text(bytes);
        self.charge(text.len().max(least))?;
        Ok(text)
    }

    fn name(&mut self, bytes: &[u8]) -> Result<String, PdfError> {
        let name = String::from_utf8_lossy(bytes);
        self.charge(name.len())?;
        Ok(name.into_owned())
    }

    /// Takes bytes from what is left of the text limit.
    fn charge(&mut self, bytes: usize) -> Result<(), PdfError> {
        let left = self.left.text_bytes.checked_sub(bytes);
        self.left.text_bytes = left.ok_or(PdfError::TooComplex)?;
        Ok(())
    }

    /// Takes the bytes of a list from what is left of the list limit, and then
    /// checks that the list can be read to its end, which copies it.
    fn check_list(&mut self, list: &Array<'a>) -> Result<(), PdfError> {
        let left = self.left.list_bytes.checked_sub(list.data().len());
        self.left.list_bytes = left.ok_or(PdfError::TooComplex)?;
        check_complete(list)
    }
}

/// The place of a widget, or `None` if it isn't a finite rectangle.
fn bounds(place: Object<'_>, frame: Frame) -> Option<Rect> {
    let object::Rect { x0, y0, x1, y1 } = object::Rect::try_from(place).ok()?;
    if ![x0, y0, x1, y1].iter().all(|value| value.is_finite()) {
        return None;
    }
    Some(frame.rect_to_displayed(Point { x: x0, y: y0 }, Point { x: x1, y: y1 }))
}

/// The state that an entry names. Some writers use a string.
fn state<'o>(object: &'o Object<'_>) -> Option<&'o [u8]> {
    match object {
        Object::Name(name) => Some(name.as_ref()),
        Object::String(text) => Some(text.as_bytes()),
        _ => None,
    }
}

/// The first of the states of a button that isn't `Off`.
fn first_on_state(states: &Dict<'_>) -> Option<Vec<u8>> {
    let mut names: Vec<Name<'_>> = states.keys().filter(|name| **name != *b"Off").collect();
    if names.len() > 1 {
        // hayro doesn't keep the order, so the entries are read as an array.
        let entries = states.data().strip_prefix(b"<<")?.strip_suffix(b">>")?;
        let entries = [b"[".as_slice(), entries, b"]".as_slice()].concat();
        let first = Array::from_bytes(&entries).and_then(|entries| {
            entries.raw_iter().find_map(|item| match item {
                MaybeRef::NotRef(Object::Name(name)) => {
                    names.iter().position(|known| **known == *name)
                }
                _ => None,
            })
        });
        if let Some(first) = first {
            names.swap(0, first);
        }
    }
    names.first().map(|name| name.to_vec())
}

/// Decodes a text string (ISO 32000-2, 7.9.2.2).
fn decode_text(bytes: &[u8]) -> String {
    if let Some(text) = bytes.strip_prefix(b"\xFE\xFF") {
        decode_utf16(text)
    } else if let Some(text) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        String::from_utf8_lossy(text).into_owned()
    } else {
        bytes.iter().map(|byte| pdf_doc_char(*byte)).collect()
    }
}

/// Decodes UTF-16BE without the language codes, which stand between two escape
/// characters.
fn decode_utf16(bytes: &[u8]) -> String {
    const ESCAPE: u16 = 0x1B;
    /// A language and a country of two letters each. The standard packs two
    /// letters into a unit, but one letter for each is accepted too.
    const LONGEST_CODE: usize = 4;

    let units = bytes.as_chunks::<2>().0.iter();
    let units: Vec<u16> = units.map(|unit| u16::from_be_bytes(*unit)).collect();
    let mut text = Vec::with_capacity(units.len());
    let mut rest = units.as_slice();
    while let [unit, after @ ..] = rest {
        let mut code = after.iter().take(LONGEST_CODE + 1);
        if *unit == ESCAPE
            && let Some(end) = code.position(|unit| *unit == ESCAPE)
        {
            rest = &after[end + 1..];
        } else {
            text.push(*unit);
            rest = after;
        }
    }
    String::from_utf16_lossy(&text)
}

/// PDFDocEncoding (ISO 32000-2, Annex D). It is Latin-1 except for these two
/// ranges and the undefined codes 0x7F, 0x9F and 0xAD.
fn pdf_doc_char(byte: u8) -> char {
    const FROM_18: [char; 8] = [
        '\u{02D8}', '\u{02C7}', '\u{02C6}', '\u{02D9}', '\u{02DD}', '\u{02DB}', '\u{02DA}',
        '\u{02DC}',
    ];
    const FROM_80: [char; 33] = [
        '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{0192}',
        '\u{2044}', '\u{2039}', '\u{203A}', '\u{2212}', '\u{2030}', '\u{201E}', '\u{201C}',
        '\u{201D}', '\u{2018}', '\u{2019}', '\u{201A}', '\u{2122}', '\u{FB01}', '\u{FB02}',
        '\u{0141}', '\u{0152}', '\u{0160}', '\u{0178}', '\u{017D}', '\u{0131}', '\u{0142}',
        '\u{0153}', '\u{0161}', '\u{017E}', '\u{FFFD}', '\u{20AC}',
    ];
    match byte {
        0x18..=0x1F => FROM_18[usize::from(byte - 0x18)],
        0x80..=0xA0 => FROM_80[usize::from(byte - 0x80)],
        0x7F | 0xAD => char::REPLACEMENT_CHARACTER,
        _ => char::from(byte),
    }
}

#[cfg(test)]
mod tests {
    use lopdf::{Dictionary, dictionary};

    use super::*;
    use crate::common;

    fn string(text: &str) -> lopdf::Object {
        lopdf::Object::string_literal(text)
    }

    /// A page with these fields.
    fn open(fields: &[Dictionary]) -> Pdf {
        let mut doc = common::document(&[common::Page::default()]);
        for field in fields {
            common::add_field(&mut doc, 1, field.clone());
        }
        Pdf::new(common::save_classic(doc)).expect("the file must open")
    }

    fn count(pdf: &Pdf, limits: Limits) -> Result<usize, PdfError> {
        read(pdf, limits).map(|fields| fields.len())
    }

    #[track_caller]
    fn assert_text_bytes(pdf: &Pdf, fields: usize, text_bytes: usize) {
        let limits = |text_bytes| Limits {
            text_bytes,
            ..Default::default()
        };
        assert_eq!(count(pdf, limits(text_bytes)), Ok(fields));
        assert_eq!(
            count(pdf, limits(text_bytes - 1)),
            Err(PdfError::TooComplex)
        );
    }

    #[track_caller]
    fn assert_list_bytes(pdf: &Pdf, fields: usize, list_bytes: usize) {
        let limits = |list_bytes| Limits {
            list_bytes,
            ..Default::default()
        };
        assert_eq!(count(pdf, limits(list_bytes)), Ok(fields));
        assert_eq!(
            count(pdf, limits(list_bytes - 1)),
            Err(PdfError::TooComplex)
        );
    }

    /// The list of annotations of the first page.
    fn first_annotations(pdf: &Pdf) -> Array<'_> {
        let page = pdf.pages().iter().next().expect("a page");
        page.raw()
            .get::<Array<'_>>("Annots")
            .expect("the annotations")
    }

    #[test]
    fn field_limits_are_errors() {
        let field = dictionary! { "FT" => "Tx", "T" => string("a"), "V" => string("bcd") };
        let pdf = open(&[field.clone(), field]);
        let widgets = |widgets| Limits {
            widgets,
            ..Default::default()
        };
        assert_eq!(count(&pdf, widgets(1)), Err(PdfError::TooComplex));
        assert_eq!(count(&pdf, widgets(2)), Ok(2));
        assert_text_bytes(&pdf, 2, 8);
    }

    #[test]
    fn inherited_text_counts_for_each_widget() {
        let mut doc = common::document(&[common::Page::default()]);
        let parent = doc.add_object(dictionary! {
            "FT" => "Ch",
            "T" => string("c"),
            "Opt" => vec![string("x"), string("")],
        });
        for _ in 0..2 {
            common::add_field(&mut doc, 1, dictionary! { "Parent" => parent });
        }
        let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
        // The name, and "x" for both the export value and the display text.
        assert_text_bytes(&pdf, 2, 2 * (1 + 2 + 2 * ITEM_BYTES));
    }

    #[test]
    fn inherited_lists_count_for_each_widget() {
        let mut doc = common::document(&[common::Page::default()]);
        let parent = doc.add_object(dictionary! {
            "FT" => "Ch",
            "T" => string("c"),
            "Opt" => vec![string("x"), string("y")],
        });
        for _ in 0..2 {
            common::add_field(&mut doc, 1, dictionary! { "Parent" => parent });
        }
        let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
        let annotations = first_annotations(&pdf);
        let widget = annotations.iter::<Dict<'_>>().next().expect("a widget");
        let parent = widget.get::<Dict<'_>>("Parent").expect("the parent");
        let options = parent.get::<Array<'_>>("Opt").expect("the options");
        // The list of the page once, and the options for each widget.
        let bytes = annotations.data().len() + 2 * options.data().len();
        assert_list_bytes(&pdf, 2, bytes);
    }

    #[test]
    fn selected_choices_count_as_a_list() {
        let selected = vec![string("x"), string("y")];
        let pdf = open(&[dictionary! { "FT" => "Ch", "V" => selected }]);
        let annotations = first_annotations(&pdf);
        let widget = annotations.iter::<Dict<'_>>().next().expect("a widget");
        let selected = widget.get::<Array<'_>>("V").expect("the choices");
        let bytes = annotations.data().len() + selected.data().len();
        assert_list_bytes(&pdf, 1, bytes);
    }

    #[test]
    fn annotations_that_are_not_widgets_count() {
        let mut doc = common::document(&[common::Page::default()]);
        for _ in 0..50 {
            let link = dictionary! { "Type" => "Annot", "Subtype" => "Link" };
            common::add_annotation(&mut doc, 1, link);
        }
        let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
        let bytes = first_annotations(&pdf).data().len();
        assert_list_bytes(&pdf, 0, bytes);
    }

    /// The smallest limit with which the fields can be read.
    fn object_bytes(doc: lopdf::Document) -> usize {
        object_bytes_of(common::save_classic(doc))
    }

    fn object_bytes_of(file: Vec<u8>) -> usize {
        let pdf = Pdf::new(file).expect("the file must open");
        let is_enough = |object_bytes| {
            let limits = Limits {
                object_bytes,
                ..Default::default()
            };
            match read(&pdf, limits) {
                Ok(_) => true,
                Err(error) => {
                    assert_eq!(error, PdfError::TooComplex);
                    false
                }
            }
        };
        let (mut low, mut high) = (0, Limits::default().object_bytes);
        assert!(is_enough(high));
        while low < high {
            let middle = low + (high - low) / 2;
            if is_enough(middle) {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        low
    }

    /// The file without the ends of all streams from the marked one on.
    fn without_ends(doc: lopdf::Document, mark: &[u8]) -> Vec<u8> {
        let mut bytes = common::save_classic(doc);
        let at = bytes.windows(mark.len()).position(|window| window == mark);
        let mut at = at.expect("the mark");
        while let Some(end) = bytes[at..].windows(9).position(|w| w == b"endstream") {
            bytes[at + end] = b'X';
            at += end;
        }
        bytes
    }

    /// How often the rest of the file is searched, which is 100,000 bytes long.
    /// `doc` makes the file, and refers to the stream without an end that it gets.
    #[track_caller]
    fn searches(doc: impl Fn(&mut lopdf::Document, lopdf::ObjectId)) -> usize {
        const PADDING: usize = 100_000;
        let mut file = common::document(&[common::Page::default()]);
        // A test can use the number before the stream.
        file.new_object_id();
        let stream = lopdf::Stream::new(Dictionary::new(), b"Marked".to_vec());
        let stream = file.add_object(stream);
        file.add_object(string(&"x".repeat(PADDING)));
        doc(&mut file, stream);
        let pdf = Pdf::new(without_ends(file, b"Marked")).expect("the file must open");
        let is_enough = |searches: usize| {
            let limits = Limits {
                // Half of one more for what else follows the stream.
                searched_bytes: searches * PADDING + PADDING / 2,
                ..Default::default()
            };
            match read(&pdf, limits) {
                Ok(_) => true,
                Err(error) => {
                    assert_eq!(error, PdfError::TooComplex);
                    false
                }
            }
        };
        (0..20).find(|searches| is_enough(*searches)).expect("few")
    }

    #[test]
    fn searches_for_the_end_of_a_stream_count() {
        assert_eq!(searches(|_, _| ()), 0);
        for key in ["Ff", "V", "DV", "MaxLen", "T", "TU", "F"] {
            for widgets in [1, 3] {
                let count = searches(|doc, stream| {
                    for _ in 0..widgets {
                        let mut field = dictionary! { "FT" => "Tx" };
                        field.set(key, stream);
                        common::add_field(doc, 1, field);
                    }
                });
                assert_eq!(count, widgets, "{key}");
            }
        }
        for key in ["AP", "AS"] {
            let count = searches(|doc, stream| {
                let mut field = dictionary! { "FT" => "Btn" };
                field.set(key, stream);
                common::add_field(doc, 1, field);
            });
            // hayro gives the dictionary of the stream as the appearances.
            assert_eq!(count, usize::from(key == "AS"), "{key}");
        }
        // The entry of a shared parent is read for each widget.
        let count = searches(|doc, stream| {
            let parent = doc.add_object(dictionary! { "FT" => "Tx", "V" => stream });
            for _ in 0..3 {
                common::add_field(doc, 1, dictionary! { "Parent" => parent });
            }
        });
        assert_eq!(count, 3);
        // Items of lists.
        let count = searches(|doc, stream| {
            let list = vec![lopdf::Object::Reference(stream); 3];
            common::add_field(doc, 1, dictionary! { "FT" => "Ch", "Opt" => list });
        });
        assert_eq!(count, 3);
        let count = searches(|doc, stream| {
            common::page_mut(doc, 1).set("Annots", stream);
        });
        assert_eq!(count, 1);
    }

    /// hayro reads these itself to decode the text.
    #[test]
    fn searches_for_the_filters_of_a_stream_count() {
        let with = |key: &'static str, value: fn(lopdf::ObjectId) -> lopdf::Object| {
            searches(move |doc, stream| {
                let mut dict = Dictionary::new();
                dict.set(key, value(stream));
                // Before the one without an end, or it would have none either.
                let text = (stream.0 - 1, 0);
                doc.set_object(text, lopdf::Stream::new(dict, b"abc".to_vec()));
                common::add_field(doc, 1, dictionary! { "FT" => "Tx", "V" => text });
            })
        };
        assert_eq!(with("F", lopdf::Object::Reference), 1);
        for key in ["DP", "DecodeParms"] {
            assert_eq!(
                with(key, |stream| vec![stream.into(); 3].into()),
                3,
                "{key}"
            );
        }
    }

    /// As an entry of each widget, and as an item of a list.
    #[test]
    fn dictionary_of_a_stream_without_an_end_counts() {
        for (key, is_list) in [("Ff", false), ("Opt", true)] {
            let with = |widgets: usize| {
                let mut doc = common::document(&[common::Page::default()]);
                let stream = lopdf::Stream::new(large_dict(), b"Marked".to_vec());
                let stream = lopdf::Object::Reference(doc.add_object(stream));
                for _ in 0..widgets {
                    let mut field = dictionary! { "FT" => "Ch" };
                    let value = if is_list {
                        vec![stream.clone()].into()
                    } else {
                        stream.clone()
                    };
                    field.set(key, value);
                    common::add_field(&mut doc, 1, field);
                }
                object_bytes_of(without_ends(doc, b"Marked"))
            };
            let [one, three] = [1, 3].map(with);
            assert!(one > 10_000, "{key}: {one}");
            assert!(three > 30_000, "{key}: {three}");
        }
        // As the list of two pages.
        let mut doc = common::document(&[common::Page::default(), common::Page::default()]);
        let stream = doc.add_object(lopdf::Stream::new(large_dict(), b"Marked".to_vec()));
        for page in [1, 2] {
            common::page_mut(&mut doc, page).set("Annots", stream);
        }
        let bytes = object_bytes_of(without_ends(doc, b"Marked"));
        assert!(bytes > 20_000, "{bytes}");
    }

    #[test]
    fn search_for_the_end_of_a_stream_is_measured() {
        let searched = |bytes: &str, length| {
            let data = stream_after(bytes.as_bytes())?;
            Some(searched_bytes(data, length, 1_000))
        };
        let spaces = " ".repeat(50);
        // The length is right, so only white space is skipped.
        assert_eq!(searched("stream\nabcendstream", Some(3)), Some(0));
        let late = format!(" %stream\n stream\r\nabc{spaces}endstream");
        assert_eq!(searched(&late, Some(3)), Some(50));
        assert_eq!(searched(&late, Some(13)), Some(40));
        // It is wrong, so all of it is searched.
        assert_eq!(searched(&late, Some(2)), Some(53));
        assert_eq!(searched(&late, Some(9_999)), Some(53));
        assert_eq!(searched(&late, None), Some(53));
        // The white space is skipped before the search starts again.
        let twice = format!("stream\nabcendstream{spaces}x");
        assert_eq!(searched(&twice, Some(12)), Some(50 + 3));
        assert_eq!(searched("stream\nabc", Some(1)), Some(3));
        for other in ["endobj", "%stream", "", " "] {
            assert_eq!(searched(other, None), None, "{other}");
        }
        assert_eq!(searched_bytes(&[b'x'; 5_000], None, 1_000), 1_009);
    }

    /// The smallest limit on searched bytes with which the fields can be read.
    fn searched(pdf: &Pdf) -> usize {
        let is_enough = |searched_bytes: usize| {
            let limits = Limits {
                searched_bytes,
                ..Default::default()
            };
            read(pdf, limits).is_ok()
        };
        let (mut low, mut high) = (0, Limits::default().searched_bytes);
        assert!(is_enough(high));
        while low < high {
            let middle = low + (high - low) / 2;
            if is_enough(middle) {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        low
    }

    /// A stream with the right length costs nothing, however long it is.
    #[test]
    fn white_space_before_the_end_of_a_stream_counts() {
        let with = |spaces: usize| {
            let mut doc = common::document(&[common::Page::default()]);
            let data = [b"abc".to_vec(), vec![b' '; spaces]].concat();
            let text = doc.add_object(lopdf::Stream::new(Dictionary::new(), data));
            for _ in 0..3 {
                common::add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "Ff" => text });
            }
            let mut bytes = common::save_classic(doc);
            let length = format!("/Length {}", 3 + spaces);
            let at = bytes.windows(length.len());
            let at = at.rev().position(|window| window == length.as_bytes());
            let at = bytes.len() - length.len() - at.expect("the length");
            let right = Pdf::new(bytes.clone()).expect("the file must open");
            let short = format!("/Length {:0width$}", 3, width = length.len() - 8);
            bytes[at..at + length.len()].copy_from_slice(short.as_bytes());
            let short = Pdf::new(bytes).expect("the file must open");
            (searched(&right), searched(&short))
        };
        let (right, short) = with(10_000);
        assert!(right < 100, "{right}");
        assert!((30_000..30_100).contains(&short), "{short}");
    }

    /// hayro looks the filters up to decrypt the data, also before it is decoded.
    #[test]
    fn encrypted_stream_is_not_decrypted_to_count_it() {
        let mut doc = common::document(&[common::Page::default()]);
        let params = vec![lopdf::Object::Reference((900, 0)); 50];
        let dict = dictionary! { "Filter" => "Crypt", "DecodeParms" => params };
        let text = doc.add_object(lopdf::Stream::new(dict, b"abc".to_vec()));
        common::add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "Ff" => text });
        let flags = doc.clone();
        common::add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "V" => text });
        // One lookup in a hundred thousand that finds nothing.
        let lost = |mut doc: lopdf::Document| {
            common::encrypt(&mut doc, "owner", "");
            let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
            let mut tree = Reader {
                left: Limits::default(),
                tree: FieldTree::new(&pdf, Limits::default()),
            };
            let limit = tree.tree.left_to_search;
            for item in first_annotations(&pdf).raw_iter() {
                let widget = tree.tree.widget(item).expect("no limit");
                let (_, widget) = widget.expect("a widget");
                for key in ["Ff", "V"] {
                    let entry = tree.tree.own(&widget, key).expect("no limit");
                    if key == "V" {
                        tree.text(entry).expect("no limit");
                    }
                }
            }
            (limit - tree.tree.left_to_search) / (limit / 100_000 + 1)
        };
        assert_eq!(lost(flags), 0);
        assert_eq!(lost(doc), 50);
    }

    /// What hayro looks up by itself to decrypt and decode a text. With a limit
    /// this small, a lookup that finds nothing costs 1.
    #[test]
    fn lookups_to_decode_a_text_count() {
        let lost = || lopdf::Object::Reference((900, 0));
        let text_with = |mut dict: Dictionary, params: Option<Dictionary>| {
            let mut doc = common::document(&[common::Page::default()]);
            let text = doc.new_object_id();
            common::add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "V" => text });
            if let Some(params) = params {
                // The last one in the file.
                let params = lopdf::Stream::new(params, b"Marked".to_vec());
                dict.set("DecodeParms", doc.add_object(params));
            }
            doc.set_object(text, lopdf::Stream::new(dict, b"abc".to_vec()));
            doc
        };
        let cost = |bytes: Vec<u8>| searched(&Pdf::new(bytes).expect("the file must open"));
        let in_text = |dict| cost(common::save_classic(text_with(dict, None)));
        let plain = in_text(Dictionary::new());
        assert_eq!(in_text(dictionary! { "Type" => lost() }), plain + 1);
        let params = dictionary! { "Predictor" => lost(), "Colors" => lost() };
        let in_dict = dictionary! { "DecodeParms" => params.clone() };
        assert_eq!(in_text(in_dict), plain + 2);
        let in_list = dictionary! { "DecodeParms" => vec![params.clone().into()] };
        assert_eq!(in_text(in_list), plain + 2);
        // The parameters can be the dictionary of a stream, also without an end.
        // What follows the stream is as long in both files.
        let numbers = dictionary! { "Predictor" => 1, "Colors" => 1 };
        let in_stream = |params| text_with(Dictionary::new(), Some(params));
        let plain = cost(common::save_classic(in_stream(numbers.clone())));
        let with_lost = cost(common::save_classic(in_stream(params.clone())));
        assert_eq!(with_lost, plain + 2);
        let plain = cost(without_ends(in_stream(numbers), b"Marked"));
        let with_lost = cost(without_ends(in_stream(params), b"Marked"));
        assert_eq!(with_lost, plain + 2);
    }

    /// hayro can have searched an object stream for what it doesn't find.
    #[test]
    fn lookups_that_find_nothing_count() {
        let with = |references: usize| {
            let mut doc = common::document(&[common::Page::default()]);
            let list = vec![lopdf::Object::Reference((900, 0)); references];
            common::page_mut(&mut doc, 1).set("Annots", list);
            Pdf::new(common::save_classic(doc)).expect("the file must open")
        };
        assert_eq!(count(&with(99_000), Limits::default()), Ok(0));
        let result = count(&with(100_000), Limits::default());
        assert_eq!(result, Err(PdfError::TooComplex));
        // An entry that isn't there isn't looked up.
        let pdf = open(&[dictionary! { "FT" => "Tx" }]);
        assert_eq!(searched(&pdf), 0);
        let pdf = open(&[dictionary! { "FT" => "Tx", "V" => (900, 0) }]);
        assert!(searched(&pdf) > 0);
    }

    /// How long the search is isn't known then, so each is a part of the limit.
    #[test]
    fn searches_in_an_object_stream_count() {
        let with = |widgets: usize| {
            let mut doc = common::document(&[common::Page::default()]);
            let text = doc.new_object_id();
            for _ in 0..widgets {
                common::add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "V" => text });
            }
            let index = format!("{} 0\n", text.0);
            let first = index.len() as i64;
            let holder = dictionary! { "Type" => "ObjXtm", "N" => 1, "First" => first };
            let content = index + "<</A 1>> stream\nabc";
            doc.add_object(lopdf::Stream::new(holder, content.into_bytes()));
            let mut bytes = common::save_classic(doc);
            // lopdf doesn't write an object stream that it is given.
            let holder = bytes.windows(6).position(|window| window == b"ObjXtm");
            bytes[holder.expect("the object stream") + 3] = b'S';
            // Without the table, hayro lists what is in the object stream.
            let table = bytes.windows(9).rposition(|window| window == b"startxref");
            bytes[table.expect("the table")] = b'X';
            let pdf = Pdf::new(bytes).expect("the file must open");
            let id = ObjRef::new(text.0, 0);
            assert!(pdf.xref().get::<Dict<'_>>(id.into()).is_some());
            count(&pdf, Limits::default())
        };
        assert_eq!(with(15), Ok(15));
        assert_eq!(with(16), Err(PdfError::TooComplex));
    }

    /// A dictionary of more than 10,000 bytes that is no use in a form.
    fn large_dict() -> Dictionary {
        dictionary! { "Padding" => string(&"x".repeat(10_000)) }
    }

    /// `doc` makes a file with that many references to a large dictionary. Each
    /// further one must cost the same.
    #[track_caller]
    fn assert_each_reference_counts(doc: impl Fn(usize) -> lopdf::Document) {
        let [one, two, three] = [1, 2, 3].map(|references| object_bytes(doc(references)));
        assert!(two - one > 10_000, "{one} {two}");
        assert_eq!(three - two, two - one);
    }

    #[test]
    fn each_reference_to_an_annotation_counts() {
        assert_each_reference_counts(|references| {
            let mut doc = common::document(&[common::Page::default()]);
            let id = doc.add_object(large_dict());
            let list = vec![lopdf::Object::Reference(id); references];
            common::page_mut(&mut doc, 1).set("Annots", list);
            doc
        });
    }

    #[test]
    fn each_reference_to_an_item_that_is_no_annotation_counts() {
        assert_each_reference_counts(|references| {
            let mut doc = common::document(&[common::Page::default()]);
            let id = doc.add_object(string(&"x".repeat(10_001)));
            let list = vec![lopdf::Object::Reference(id); references];
            common::page_mut(&mut doc, 1).set("Annots", list);
            doc
        });
    }

    #[test]
    fn each_reference_in_a_list_of_choices_counts() {
        for key in ["Opt", "V", "DV"] {
            assert_each_reference_counts(|references| {
                let mut doc = common::document(&[common::Page::default()]);
                let id = doc.add_object(large_dict());
                let list = lopdf::Object::Array(vec![id.into(); references]);
                let mut field = dictionary! { "FT" => "Ch" };
                field.set(key, list);
                common::add_field(&mut doc, 1, field);
                doc
            });
        }
    }

    /// Entries that are read, whether each refers to the dictionary or holds it.
    #[test]
    fn entries_of_each_widget_count() {
        let keys = ["FT", "Ff", "V", "DV", "MaxLen", "T", "TU", "F"];
        for key in keys {
            for is_reference in [true, false] {
                let with = |is_large: bool| {
                    let mut doc = common::document(&[common::Page::default()]);
                    let value = if is_large {
                        large_dict()
                    } else {
                        Dictionary::new()
                    };
                    let value: lopdf::Object = if is_reference {
                        doc.add_object(value).into()
                    } else {
                        value.into()
                    };
                    let mut field = dictionary! { "FT" => "Tx" };
                    field.set(key, value);
                    common::add_field(&mut doc, 1, field);
                    object_bytes(doc)
                };
                let more = with(true) - with(false);
                // One that is written in the widget counts with it as well.
                let least = if is_reference { 10_000 } else { 20_000 };
                assert!(more > least, "{key} {is_reference}: {more}");
            }
        }
    }

    #[test]
    fn appearance_and_place_count() {
        let with = |key: &str, value: lopdf::Object| {
            let mut doc = common::document(&[common::Page::default()]);
            let value = doc.add_object(value);
            let mut field = dictionary! { "FT" => "Btn" };
            field.set(key, value);
            common::add_field(&mut doc, 1, field);
            object_bytes(doc)
        };
        for key in ["AP", "AS"] {
            let more = with(key, large_dict().into()) - with(key, Dictionary::new().into());
            assert!(more > 10_000, "{key}: {more}");
        }
        // What follows the four numbers isn't used.
        let place = |more: usize| lopdf::Object::Array(vec![100.into(); 4 + more]);
        let more = with("Rect", place(5_000)) - with("Rect", place(0));
        assert!(more > 10_000, "{more}");
        // Of a type that can't be used.
        for key in ["AP", "Rect", "Subtype"] {
            let more = with(key, string(&"x".repeat(10_001))) - with(key, string(""));
            assert!(more > 10_000, "{key}: {more}");
        }
        let corner = |corner: lopdf::Object| {
            let mut doc = common::document(&[common::Page::default()]);
            let mut place = vec![100.into(); 4];
            place[0] = doc.add_object(corner).into();
            common::add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "Rect" => place });
            object_bytes(doc)
        };
        let more = corner(string(&"x".repeat(10_001))) - corner(string(""));
        assert!(more > 10_000, "{more}");
    }

    #[test]
    fn states_of_each_button_count() {
        let with = |buttons: usize| {
            let mut doc = common::document(&[common::Page::default()]);
            let states = doc.add_object(dictionary! { "On" => large_dict() });
            for _ in 0..buttons {
                let field = dictionary! {
                    "FT" => "Btn",
                    "AP" => dictionary! { "N" => states },
                };
                common::add_field(&mut doc, 1, field);
            }
            object_bytes(doc)
        };
        let one = with(1);
        assert!(one > 10_000);
        assert_eq!(with(3), 3 * one);
    }

    /// hayro doesn't find the field type at first. A wrong offset then makes it
    /// search the file for objects, so the second widget has one.
    #[test]
    fn entry_found_by_a_late_repair_is_read() {
        let mut doc = common::document(&[common::Page::default()]);
        let name = doc.add_object(lopdf::Object::Name(b"Tx".to_vec()));
        let widgets = [0, 1].map(|_| common::add_field(&mut doc, 1, dictionary! { "FT" => name }));
        let mut bytes = common::save_classic(doc);
        let table = bytes.windows(5).rposition(|window| window == b"\nxref");
        let table = table.expect("the table");
        // The entry of an object: its offset is wrong, or it isn't in use.
        let mut change = |(number, _): lopdf::ObjectId, at: usize, with: u8| {
            let lines: Vec<usize> = bytes[table + 1..]
                .iter()
                .enumerate()
                .filter_map(|(at, byte)| (*byte == b'\n').then_some(table + 2 + at))
                .collect();
            let entry = lines[1 + number as usize];
            bytes[entry + at] = with;
        };
        change(name, 17, b'f');
        change(widgets[1], 1, b'9');
        let pdf = Pdf::new(bytes).expect("the file must open");
        assert_eq!(count(&pdf, Limits::default()), Ok(1));
    }

    /// An appearance that refers back to its widget has no states.
    #[test]
    fn appearance_that_is_the_widget_has_no_states() {
        let mut doc = common::document(&[common::Page::default()]);
        let id = common::add_field(&mut doc, 1, dictionary! { "FT" => "Btn", "AS" => "Yes" });
        let appearance = doc.add_object(dictionary! { "N" => id });
        let field = doc.get_dictionary_mut(id).expect("the field");
        field.set("AP", appearance);
        let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
        let fields = read(&pdf, Limits::default()).expect("the fields");
        let kind = FieldKind::CheckBox {
            on_state: "Yes".into(),
            checked: true,
        };
        assert!(fields[0].kind == kind);
    }

    #[test]
    fn field_that_is_its_own_value_is_not_signed() {
        let mut doc = common::document(&[common::Page::default()]);
        let id = common::add_field(&mut doc, 1, dictionary! { "FT" => "Sig" });
        let field = doc.get_dictionary_mut(id).expect("the field");
        field.set("V", id);
        let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
        let fields = read(&pdf, Limits::default()).expect("the fields");
        assert!(fields[0].kind == FieldKind::Signature { signed: false });
    }

    /// A parent is kept, so it is parsed once for all its widgets.
    #[test]
    fn shared_parent_counts_once() {
        let with = |is_large: bool| {
            let mut doc = common::document(&[common::Page::default()]);
            let mut parent = if is_large {
                large_dict()
            } else {
                Dictionary::new()
            };
            parent.set("FT", "Tx");
            let parent = doc.add_object(parent);
            for _ in 0..3 {
                common::add_field(&mut doc, 1, dictionary! { "Parent" => parent });
            }
            object_bytes(doc)
        };
        let more = with(true) - with(false);
        assert!((10_000..10_100).contains(&more), "{more}");
    }

    /// A parent that can't be used isn't kept.
    #[test]
    fn each_reference_to_a_parent_that_is_no_dictionary_counts() {
        assert_each_reference_counts(|references| {
            let mut doc = common::document(&[common::Page::default()]);
            let parent = doc.add_object(string(&"x".repeat(10_001)));
            for _ in 0..references {
                common::add_field(&mut doc, 1, dictionary! { "Parent" => parent });
            }
            doc
        });
    }

    #[test]
    fn empty_choices_and_streams_count() {
        let selected = vec![string(""); 3];
        let pdf = open(&[dictionary! { "FT" => "Ch", "V" => selected }]);
        // The newlines between them aren't counted as well.
        assert_text_bytes(&pdf, 1, 3 * ITEM_BYTES);

        let mut doc = common::document(&[common::Page::default()]);
        let text = lopdf::Stream::new(Dictionary::new(), b"abc".to_vec());
        let text = doc.add_object(text);
        common::add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "V" => text });
        let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
        // Once as it is in the file, and once decoded.
        assert_text_bytes(&pdf, 1, 3 + 3);
    }

    #[test]
    fn skipped_language_codes_count() {
        // Six bytes for each code, of which nothing is left.
        let codes = b"\x00\x1Ben\x00\x1B".repeat(100);
        let text = [b"\xFE\xFF".to_vec(), codes].concat();
        assert_eq!(decode_text(&text), "");
        let value = lopdf::Object::string_literal(text);
        let pdf = open(&[dictionary! { "FT" => "Tx", "V" => value }]);
        assert_text_bytes(&pdf, 1, 299);
    }

    #[test]
    fn pdf_doc_encoding_has_every_code() {
        let undefined: Vec<u8> = (0..=255)
            .filter(|byte| pdf_doc_char(*byte) == char::REPLACEMENT_CHARACTER)
            .collect();
        assert_eq!(undefined, [0x7F, 0x9F, 0xAD]);
        // The first and last of each range.
        let bytes = b"\t\x18\x1F ~\x80\x9E\xA0\xA1\xFF";
        assert_eq!(decode_text(bytes), "\t˘˜ ~•ž€¡ÿ");
        assert_eq!(decode_text(b"\x84\x8A\x90\x92\x93\x97"), "—−’™ﬁŠ");
    }
}
