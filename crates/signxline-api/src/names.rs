//! Field names in any case (D-0180).
//!
//! A request may spell a field name of the contract in any case. [`canonical`]
//! puts the contract's spelling in place of each before anything reads the
//! body, so that the check of the refused fields ([`crate::fields`]) and the
//! typed parser see the same names: both go through
//! [`parse_json`](crate::json::parse_json), which calls it once.
//!
//! - A name is matched only where the contract has it. The body's
//!   [`ContractType`] says which names it has and what each field holds
//!   ([`crate::contract_names`], generated from the contract), and so on down.
//! - Everything else is copied as it is: values, names the contract doesn't
//!   have, and all below a field that holds no type of the contract, such as a
//!   map whose keys the caller chooses.
//! - A name that one object has more than once is kept once, in its first
//!   place, if all its values are exactly the same ([`crate::same`]). If one
//!   differs, the body is refused, before a reader could keep one of them and
//!   drop the other. In an object of the contract, names that differ in case
//!   only are the same. Elsewhere only equal ones are: there the caller chose
//!   them, and no reader takes one for the other.
//!
//! What the readers get therefore has no name twice in one object, with one
//! exception: a name without a text, which has half of a surrogate pair or is
//! no UTF-8. It is equal to no other, so it can stay repeated. Every reader
//! refuses such a name, so only an object that nobody reads can have it.
//!
//! Between two values, names are compared as they stand after this pass. So
//! names that the contract doesn't have must be spelled alike there, even in
//! an object of the contract: two values that differ only in the case of such
//! a name are not the same, and the body is refused.
//!
//! A body without a repeat is read in one pass. At the first repeat the pass
//! starts again, once, and now also shortens white space and compares. A value
//! is compared when it ends, after the repeats inside it are gone. If it is the
//! same as the first one, it is dropped and never looked at again; if not,
//! reading ends. So all comparing of a body of `n` bytes looks at a fixed
//! multiple of `n` bytes, and sorting the names in it at up to `log n` times as
//! many, however often names are repeated, however long they are and however
//! deep they are nested. Memory is a fixed multiple of `n` too.
//!
//! A body may hold [`MAX_VALUES`] names and values and be nested [`MAX_LEVELS`]
//! deep. Both are counted here, and what is one too many ends the reading before
//! anything is kept for it. So all that is kept beside copies of the text has an
//! upper limit, here and in the types that are read.
//!
//! This is a pass over the text and not a serde visitor. A visitor gets
//! values, not their text, so it would write a number like `1.50` back in
//! another form. It also couldn't skip a deeply nested field that nobody
//! reads, which serde does. The pass checks no syntax, except that of a
//! field it drops. It changes only names, each into another name, and white
//! space, and drops only whole fields. So what is no JSON stays no JSON, and
//! the parser that runs after it refuses it.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

use serde::de::DeserializeOwned;

pub use crate::contract_names::{ContractType, Shape};
use crate::same::{is_space, same, string_end, value};

/// How many objects and lists may be open at once. serde_json goes 128 deep in
/// what is read, and skips any depth in what is not.
pub(crate) const MAX_LEVELS: usize = 1000;

/// How many names and values a body may hold, each object and each list
/// counted twice. The largest envelope to expect needs under a quarter
/// (D-0180).
pub(crate) const MAX_VALUES: usize = 2_000_000;

/// A type that a JSON request body is read into: a request type, or a probe
/// of [`crate::fields`]. All types that read the body of one operation name
/// the same [`ContractType`], that of the operation's body in the contract.
pub trait RequestBody: DeserializeOwned {
    const CONTRACT: ContractType;
}

// Read the whole object before refusing a resource so malformed JSON still fails.
#[derive(serde::Deserialize)]
pub(crate) struct BulkSendBatchRequest {}
impl RequestBody for BulkSendBatchRequest {
    const CONTRACT: ContractType = ContractType::BulkSendBatchRequest;
}
#[derive(serde::Deserialize)]
pub(crate) struct BulkSendBatchActionRequest {}
impl RequestBody for BulkSendBatchActionRequest {
    const CONTRACT: ContractType = ContractType::BulkSendBatchActionRequest;
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BulkSendRequest {
    pub batch_name: Option<String>,
    #[serde(flatten)]
    pub options: std::collections::BTreeMap<String, serde_json::Value>,
    pub envelope_or_template_id: Option<String>,
}
impl RequestBody for BulkSendRequest {
    const CONTRACT: ContractType = ContractType::BulkSendRequest;
}
pub(crate) type EnvelopeNotificationRequest = crate::notices::NotificationInput;
impl RequestBody for EnvelopeNotificationRequest {
    const CONTRACT: ContractType = ContractType::EnvelopeNotificationRequest;
}
#[derive(serde::Deserialize)]
pub(crate) struct DocumentVisibilityList {
    #[serde(default, rename = "documentVisibility")]
    pub pairs: Vec<crate::visibility::VisibilityPatch>,
}
impl RequestBody for DocumentVisibilityList {
    const CONTRACT: ContractType = ContractType::DocumentVisibilityList;
}
pub(crate) type Workflow = crate::workflow::WorkflowInput;
impl RequestBody for Workflow {
    const CONTRACT: ContractType = ContractType::Workflow;
}
pub(crate) type ScheduledSending = crate::workflow::ScheduleInput;
impl RequestBody for ScheduledSending {
    const CONTRACT: ContractType = ContractType::ScheduledSending;
}
pub(crate) type WorkflowStep = crate::workflow::StepInput;
impl RequestBody for WorkflowStep {
    const CONTRACT: ContractType = ContractType::WorkflowStep;
}
pub(crate) type DelayedRouting = crate::workflow::DelayInput;
impl RequestBody for DelayedRouting {
    const CONTRACT: ContractType = ContractType::DelayedRouting;
}
#[derive(serde::Deserialize)]
pub(crate) struct NotificationDefaults {}
impl RequestBody for NotificationDefaults {
    const CONTRACT: ContractType = ContractType::NotificationDefaults;
}

/// Read by the table of [`crate::account_settings`].
#[derive(serde::Deserialize)]
pub(crate) struct AccountSettings(pub serde_json::Map<String, serde_json::Value>);
impl RequestBody for AccountSettings {
    const CONTRACT: ContractType = ContractType::AccountSettingsInformation;
}
#[derive(serde::Deserialize)]
pub(crate) struct TabSettings(pub serde_json::Map<String, serde_json::Value>);
impl RequestBody for TabSettings {
    const CONTRACT: ContractType = ContractType::TabAccountSettings;
}
#[derive(serde::Deserialize)]
pub(crate) struct PasswordRules(pub serde_json::Map<String, serde_json::Value>);
impl RequestBody for PasswordRules {
    const CONTRACT: ContractType = ContractType::AccountPasswordRules;
}
#[derive(serde::Deserialize)]
pub(crate) struct UserInformation(pub serde_json::Value);
impl RequestBody for UserInformation {
    const CONTRACT: ContractType = ContractType::UserInformation;
}
#[derive(serde::Deserialize)]
pub(crate) struct UserAuthorizationCreateRequest(pub serde_json::Value);
impl RequestBody for UserAuthorizationCreateRequest {
    const CONTRACT: ContractType = ContractType::UserAuthorizationCreateRequest;
}
#[derive(serde::Deserialize)]
pub(crate) struct UserAuthorizationUpdateRequest(pub serde_json::Value);
impl RequestBody for UserAuthorizationUpdateRequest {
    const CONTRACT: ContractType = ContractType::UserAuthorizationUpdateRequest;
}
#[derive(serde::Deserialize)]
pub(crate) struct UserAuthorizationsRequest(pub serde_json::Value);
impl RequestBody for UserAuthorizationsRequest {
    const CONTRACT: ContractType = ContractType::UserAuthorizationsRequest;
}
#[derive(serde::Deserialize)]
pub(crate) struct UserAuthorizationsDeleteRequest(pub serde_json::Value);
impl RequestBody for UserAuthorizationsDeleteRequest {
    const CONTRACT: ContractType = ContractType::UserAuthorizationsDeleteRequest;
}
#[derive(serde::Deserialize)]
pub(crate) struct NewUsersDefinition(pub serde_json::Value);
impl RequestBody for NewUsersDefinition {
    const CONTRACT: ContractType = ContractType::NewUsersDefinition;
}
#[derive(serde::Deserialize)]
pub(crate) struct UserInformationList(pub serde_json::Value);
impl RequestBody for UserInformationList {
    const CONTRACT: ContractType = ContractType::UserInformationList;
}
#[derive(serde::Deserialize)]
pub(crate) struct UserInfoList(pub serde_json::Value);
impl RequestBody for UserInfoList {
    const CONTRACT: ContractType = ContractType::UserInfoList;
}
#[derive(serde::Deserialize)]
pub(crate) struct Brand(pub serde_json::Value);
impl RequestBody for Brand {
    const CONTRACT: ContractType = ContractType::Brand;
}
#[derive(serde::Deserialize)]
pub(crate) struct BrandsRequest(pub serde_json::Value);
impl RequestBody for BrandsRequest {
    const CONTRACT: ContractType = ContractType::BrandsRequest;
}
#[derive(serde::Deserialize)]
pub(crate) struct SigningGroup(pub serde_json::Value);
impl RequestBody for SigningGroup {
    const CONTRACT: ContractType = ContractType::SigningGroup;
}
#[derive(serde::Deserialize)]
pub(crate) struct SigningGroupUsers(pub serde_json::Value);
impl RequestBody for SigningGroupUsers {
    const CONTRACT: ContractType = ContractType::SigningGroupUsers;
}
#[derive(serde::Deserialize)]
pub(crate) struct SigningGroupInformation(pub serde_json::Value);
impl RequestBody for SigningGroupInformation {
    const CONTRACT: ContractType = ContractType::SigningGroupInformation;
}
#[derive(serde::Deserialize)]
pub(crate) struct GroupInformation(pub serde_json::Value);
impl RequestBody for GroupInformation {
    const CONTRACT: ContractType = ContractType::GroupInformation;
}
#[derive(serde::Deserialize)]
pub(crate) struct PermissionProfile(pub serde_json::Map<String, serde_json::Value>);
impl RequestBody for PermissionProfile {
    const CONTRACT: ContractType = ContractType::PermissionProfile;
}
pub(crate) type AccountCustomField = crate::account_fields::FieldInput;
impl RequestBody for AccountCustomField {
    const CONTRACT: ContractType = ContractType::CustomField;
}

/// An object has the same name twice, with different values, or the body has too
/// many levels or values.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refused<'a> {
    /// The text up to and with the second name, or what is one too many. It
    /// is no complete JSON, so a parser finds an error in it: the one it would
    /// have found first in the whole text.
    pub(crate) read: Cow<'a, [u8]>,
}

/// `bytes` with every known field name in the contract's spelling, and each
/// name once in an object; borrowed when it is so already. `body` is the type
/// of the outermost object.
pub(crate) fn canonical(bytes: &[u8], body: ContractType) -> Result<Cow<'_, [u8]>, Refused<'_>> {
    match pass(bytes, body, false) {
        Ok(read) => Ok(read),
        Err(Stop::Refused(refused)) => Err(refused),
        Err(Stop::Repeat) => pass(bytes, body, true).map_err(|stop| match stop {
            Stop::Refused(refused) => refused,
            Stop::Repeat => unreachable!("this pass compares repeats"),
        }),
    }
}

/// Why a [`pass`] ends early.
enum Stop<'a> {
    /// A name is repeated, and the pass doesn't compare.
    Repeat,
    Refused(Refused<'a>),
}

/// A field whose name its object has already. All places are in the text
/// written so far.
struct Repeat {
    /// How many objects and lists are open around the field.
    level: usize,
    /// The end of the first of the two names.
    first: usize,
    /// The comma before this field.
    comma: usize,
    /// This field's name.
    name: std::ops::Range<usize>,
}

/// [`canonical`], with or without `compare`.
fn pass(bytes: &[u8], body: ContractType, compare: bool) -> Result<Cow<'_, [u8]>, Stop<'_>> {
    let mut out = Rewrite::new(bytes);
    let mut seen = Seen::default();
    let mut open: Vec<Open> = Vec::new();
    // What the next value holds, and whether a string would be a name.
    let mut shape = Shape::Object(body);
    let mut name_next = false;
    // The repeats whose value isn't read yet, the innermost last, and the
    // last comma in an object.
    let mut repeats: Vec<Repeat> = Vec::new();
    let mut comma = 0;
    // The body is a value.
    let mut values = 1;
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'"' => {
                let Some(end) = string_end(bytes, at) else {
                    break;
                };
                if name_next {
                    name_next = false;
                    // With its value.
                    values += 2;
                    if values > MAX_VALUES {
                        return Err(out.refused(end));
                    }
                    let object = match open.last() {
                        Some(&Open::Object(object)) => object,
                        _ => None,
                    };
                    let name = decode(&bytes[at..end]);
                    let known = name.as_deref().and_then(|name| field(object?, name));
                    shape = known.map_or(Shape::Value, |(_, shape)| shape);
                    let start = out.len(at);
                    let name = match (known, name) {
                        (Some((name, _)), _) => {
                            out.name(at..end, name);
                            Some(Cow::Borrowed(name))
                        }
                        (None, Some(name)) if object.is_some() => Some(lowercase(name)),
                        // No text, such as half of a surrogate pair. A reader
                        // of this name refuses it, so it can't have two.
                        (None, name) => name,
                    };
                    let name_end = out.len(end);
                    if let Some(first) = name.and_then(|name| seen.insert(name, name_end)) {
                        if !compare {
                            return Err(Stop::Repeat);
                        }
                        repeats.push(Repeat {
                            level: open.len(),
                            first,
                            comma,
                            name: start..name_end,
                        });
                    }
                }
                at = end;
                continue;
            }
            b'{' => {
                values += 1;
                if values > MAX_VALUES || open.len() == MAX_LEVELS {
                    return Err(out.refused(at + 1));
                }
                open.push(Open::Object(match shape {
                    Shape::Object(object) => Some(object),
                    _ => None,
                }));
                seen.open();
                name_next = true;
            }
            b'[' => {
                // With its first item, if it has one.
                let first = bytes[at + 1..].iter().find(|b| !is_space(b));
                values += 1 + usize::from(first != Some(&b']'));
                if values > MAX_VALUES || open.len() == MAX_LEVELS {
                    return Err(out.refused(at + 1));
                }
                let items = match shape {
                    Shape::List(items) => Some(items),
                    _ => None,
                };
                open.push(Open::List(items));
                shape = items.map_or(Shape::Value, Shape::Object);
            }
            b'}' | b']' => {
                out = settle(out, at, &mut repeats, open.len())?;
                if let Some(Open::Object(_)) = open.pop() {
                    seen.close();
                }
                name_next = false;
            }
            b',' => match open.last() {
                Some(Open::Object(_)) => {
                    out = settle(out, at, &mut repeats, open.len())?;
                    comma = out.len(at);
                    name_next = true;
                }
                Some(Open::List(items)) => {
                    shape = items.map_or(Shape::Value, Shape::Object);
                    values += 1;
                    if values > MAX_VALUES {
                        return Err(out.refused(at + 1));
                    }
                }
                None => break,
            },
            // The first value of a name is read again for each repeat, so its
            // length must be that of its content. One space stays: without any,
            // `1 2` would become a number.
            b' ' | b'\t' | b'\r' | b'\n' if compare => {
                let rest = bytes[at..].iter();
                let run = rest.take_while(|b| is_space(b)).count();
                out.skip(at + 1..at + run);
                at += run;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    Ok(out.finish(bytes.len()))
}

/// At `at`, a field of the innermost object ends. If that was a repeat, it is
/// dropped when its value is the same as the first one's.
fn settle<'a>(
    mut out: Rewrite<'a>,
    at: usize,
    repeats: &mut Vec<Repeat>,
    level: usize,
) -> Result<Rewrite<'a>, Stop<'a>> {
    let Some(repeat) = repeats.pop_if(|repeat| repeat.level == level) else {
        return Ok(out);
    };
    let text = out.text(at);
    let blank = |text: &[u8]| text.iter().all(is_space);
    // The first value is JSON up to its end, and this field is nothing but
    // its name and its value, after a comma: only then it can be left out.
    let first = value(&text[repeat.first..]);
    let again = value(&text[repeat.name.end..]);
    let is_same = match (first, again) {
        (Some((first, _)), Some((again, length))) => {
            blank(&text[repeat.comma + 1..repeat.name.start])
                && blank(&text[repeat.name.end + length..])
                && same(first, again)
        }
        _ => false,
    };
    if is_same {
        out.cut(repeat.comma);
        return Ok(out);
    }
    out.cut(repeat.name.end);
    Err(out.refused(at))
}

/// An object or a list the pass is inside of, and its type in the contract:
/// for a list, that of its items. As small as can be, because a body can have
/// as many levels as bytes.
#[derive(Clone, Copy)]
enum Open {
    Object(Option<ContractType>),
    List(Option<ContractType>),
}

/// The text of a JSON string, given with its quotes.
fn decode(string: &[u8]) -> Option<Cow<'_, str>> {
    if string.contains(&b'\\') {
        return serde_json::from_slice(string).ok().map(Cow::Owned);
    }
    let text = std::str::from_utf8(&string[1..string.len() - 1]).ok()?;
    Some(Cow::Borrowed(text))
}

/// The field of `object` with this name in any case.
fn field(object: ContractType, name: &str) -> Option<(&'static str, Shape)> {
    // A draft update can send the envelope. Never drop a template supplied
    // there just because the contract lists it only on creation.
    if matches!(object, ContractType::Envelope) {
        for template in ["templateId", "templateRoles", "compositeTemplates"] {
            if template.eq_ignore_ascii_case(name) {
                return Some((template, Shape::Value));
            }
        }
    }
    let fields = object.fields();
    let found = fields.binary_search_by(|(field, _)| cmp_in_any_case(field, name));
    found.ok().map(|i| fields[i])
}

fn cmp_in_any_case(a: &str, b: &str) -> Ordering {
    let lower = |b: u8| b.to_ascii_lowercase();
    a.bytes().map(lower).cmp(b.bytes().map(lower))
}

fn lowercase(name: Cow<'_, str>) -> Cow<'_, str> {
    if name.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        name
    }
}

/// The text written so far. It is copied from the first change on.
struct Rewrite<'a> {
    bytes: &'a [u8],
    out: Vec<u8>,
    /// How much of `bytes` is in `out`.
    copied: usize,
}

impl<'a> Rewrite<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Rewrite {
            bytes,
            out: Vec::new(),
            copied: 0,
        }
    }

    /// How long the text up to `at` is, no earlier than the last change.
    fn len(&self, at: usize) -> usize {
        self.out.len() + (at - self.copied)
    }

    /// The text up to `at`, copied.
    fn text(&mut self, at: usize) -> &[u8] {
        self.skip(at..at);
        &self.out
    }

    /// What was copied ends at `len`.
    fn cut(&mut self, len: usize) {
        self.out.truncate(len);
    }

    /// `place` is left out.
    fn skip(&mut self, place: std::ops::Range<usize>) {
        if self.out.is_empty() {
            // No change makes the text longer.
            self.out.reserve_exact(self.bytes.len());
        }
        self.out
            .extend_from_slice(&self.bytes[self.copied..place.start]);
        self.copied = place.end;
    }

    /// The string at `place` becomes `name`, a name of the contract, which
    /// has nothing to escape.
    fn name(&mut self, place: std::ops::Range<usize>, name: &str) {
        if self.bytes[place.start + 1..place.end - 1] == *name.as_bytes() {
            return;
        }
        self.skip(place);
        self.out.push(b'"');
        self.out.extend_from_slice(name.as_bytes());
        self.out.push(b'"');
    }

    /// Reading stops, with the text up to `end`.
    fn refused(self, end: usize) -> Stop<'a> {
        let read = self.finish(end);
        Stop::Refused(Refused { read })
    }

    /// The text up to `end`.
    fn finish(mut self, end: usize) -> Cow<'a, [u8]> {
        if self.copied == 0 {
            return Cow::Borrowed(&self.bytes[..end]);
        }
        self.out.extend_from_slice(&self.bytes[self.copied..end]);
        Cow::Owned(self.out)
    }
}

/// The names each open object has so far, each with where it ends in the text
/// written.
#[derive(Default)]
struct Seen<'a> {
    /// The names of all open objects, the innermost last, each with where its
    /// own start. So a small object, as nearly all are, allocates nothing.
    names: Vec<(Cow<'a, str>, usize)>,
    starts: Vec<usize>,
    /// The names of objects with more than [`Seen::SMALL`], with how many
    /// objects were open: comparing each name with all others would take too
    /// long there.
    large: Vec<(usize, HashMap<Cow<'a, str>, usize>)>,
}

impl<'a> Seen<'a> {
    const SMALL: usize = 16;

    fn open(&mut self) {
        self.starts.push(self.names.len());
    }

    fn close(&mut self) {
        if self.large.last().is_some_and(|l| l.0 == self.starts.len()) {
            self.large.pop();
        }
        if let Some(start) = self.starts.pop() {
            self.names.truncate(start);
        }
    }

    /// Adds a name to the innermost object. If it has it already, nothing
    /// changes, and the end of the first one is returned.
    fn insert(&mut self, name: Cow<'a, str>, end: usize) -> Option<usize> {
        let level = self.starts.len();
        if let Some((at, names)) = self.large.last_mut()
            && *at == level
        {
            return match names.entry(name) {
                Entry::Occupied(first) => Some(*first.get()),
                Entry::Vacant(new) => {
                    new.insert(end);
                    None
                }
            };
        }
        let start = self.starts.last().copied().unwrap_or_default();
        if let Some((_, first)) = self.names[start..].iter().find(|(n, _)| *n == name) {
            return Some(*first);
        }
        self.names.push((name, end));
        if self.names.len() - start > Self::SMALL {
            self.large
                .push((level, self.names.drain(start..).collect()));
        }
        None
    }
}

/// What the fuzz target `json` checks: what is JSON stays JSON, and nothing else
/// becomes it. For JSON, `canonical` twice gives the same as once, and no object
/// has a name twice.
#[cfg(any(fuzzing, test))]
pub fn fuzz(bytes: &[u8], body: ContractType) {
    let is_json = |text: &[u8]| serde_json::from_slice::<serde::de::IgnoredAny>(text).is_ok();
    match canonical(bytes, body) {
        Ok(once) => {
            assert_eq!(is_json(bytes), is_json(&once));
            // No reader takes anything else.
            if is_json(&once) {
                let twice = canonical(&once, body);
                assert!(twice.is_ok_and(|twice| twice == once));
                let _ = serde_json::from_slice::<NoNameTwice>(&once);
            }
        }
        Err(Refused { read }) => assert!(!is_json(&read)),
    }
}

/// Reads any JSON and panics when an object has a name twice. Not with
/// `serde_json::Value`: to it, a few names of serde_json's own mean something
/// else (`$serde_json::private::RawValue`).
#[cfg(any(fuzzing, test))]
struct NoNameTwice;

#[cfg(any(fuzzing, test))]
impl<'de> serde::Deserialize<'de> for NoNameTwice {
    fn deserialize<D: serde::Deserializer<'de>>(json: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> serde::de::Visitor<'de> for Any {
            type Value = NoNameTwice;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<NoNameTwice, E> {
                Ok(NoNameTwice)
            }
            fn visit_bool<E>(self, _: bool) -> Result<NoNameTwice, E> {
                Ok(NoNameTwice)
            }
            fn visit_i64<E>(self, _: i64) -> Result<NoNameTwice, E> {
                Ok(NoNameTwice)
            }
            fn visit_u64<E>(self, _: u64) -> Result<NoNameTwice, E> {
                Ok(NoNameTwice)
            }
            fn visit_f64<E>(self, _: f64) -> Result<NoNameTwice, E> {
                Ok(NoNameTwice)
            }
            fn visit_str<E>(self, _: &str) -> Result<NoNameTwice, E> {
                Ok(NoNameTwice)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut list: A,
            ) -> Result<NoNameTwice, A::Error> {
                while list.next_element::<NoNameTwice>()?.is_some() {}
                Ok(NoNameTwice)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut object: A,
            ) -> Result<NoNameTwice, A::Error> {
                let mut names = std::collections::HashSet::new();
                while let Some(name) = object.next_key::<String>()? {
                    assert!(names.insert(name), "a name is there twice");
                    object.next_value::<NoNameTwice>()?;
                }
                Ok(NoNameTwice)
            }
        }
        json.deserialize_any(Any)
    }
}

/// Reads a request type or a probe as serde would, but from its body's
/// [`ContractType`] in place of a text, to compare the names of the two.
#[cfg(test)]
pub(crate) mod walk {
    use std::cell::RefCell;

    use serde::de::value::{Error, MapDeserializer, SeqDeserializer};
    use serde::de::{Deserializer, IntoDeserializer, Visitor};
    use serde::forward_to_deserialize_any;

    use super::{RequestBody, Shape};

    /// The fields `T` reads that the contract doesn't have there, as
    /// `Type.field`: a request must spell them exactly. There are a few where
    /// one Rust type reads several types of the contract, and none else should
    /// be: a slip in a name shows here.
    pub(crate) fn unknown<T: RequestBody>() -> Vec<String> {
        let unknown = RefCell::default();
        if let Err(e) = T::deserialize(Walk(Shape::Object(T::CONTRACT), &unknown)) {
            panic!("{}: {e}", std::any::type_name::<T>());
        }
        unknown.into_inner()
    }

    /// A value of this shape. A plain one is the text `true`, which every
    /// field that isn't a list or an object takes.
    #[derive(Clone, Copy)]
    struct Walk<'a>(Shape, &'a RefCell<Vec<String>>);

    impl IntoDeserializer<'_, Error> for Walk<'_> {
        type Deserializer = Self;

        fn into_deserializer(self) -> Self {
            self
        }
    }

    impl<'de> Deserializer<'de> for Walk<'_> {
        type Error = Error;

        /// A reader that takes any JSON gets an object as an empty one: the names
        /// in it are compared where its own type is read.
        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self.0 {
                Shape::Object(_) => self.deserialize_map(visitor),
                Shape::Value | Shape::List(_) => visitor.visit_str("true"),
            }
        }

        fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            visitor.visit_some(self)
        }

        fn deserialize_newtype_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            visitor: V,
        ) -> Result<V::Value, Error> {
            visitor.visit_newtype_struct(self)
        }

        fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            let item = match self.0 {
                Shape::List(items) => Walk(Shape::Object(items), self.1),
                Shape::Value => self,
                Shape::Object(object) => panic!("{object:?} is read as a list"),
            };
            visitor.visit_seq(SeqDeserializer::new([item].into_iter()))
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            name: &'static str,
            fields: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Error> {
            let Shape::Object(object) = self.0 else {
                panic!("{name} is read from {:?}", self.0);
            };
            let known = object.fields();
            let fields = fields.iter().map(|field| {
                let known = known.iter().find(|(known, _)| known == field);
                let shape = known.map_or(Shape::Value, |(_, shape)| *shape);
                if known.is_none() {
                    self.1.borrow_mut().push(format!("{object:?}.{field}"));
                }
                (*field, Walk(shape, self.1))
            });
            visitor.visit_map(MapDeserializer::new(fields))
        }

        /// The caller asks for an object without its fields: there is none.
        fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            visitor.visit_map(MapDeserializer::new(std::iter::empty::<(&str, Walk)>()))
        }

        forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            unit unit_struct tuple tuple_struct enum identifier ignored_any
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;
    use std::time::Instant;

    use serde_json::Value;

    use super::{
        ContractType, MAX_LEVELS, MAX_VALUES, Refused, RequestBody, Shape, canonical, walk,
    };
    use crate::connect::ConfigInput;
    use crate::custom_fields::{CustomFieldRef, CustomFieldsInput};
    use crate::disclosure::DisclosureInput;
    use crate::folders::FoldersRequest;
    use crate::json::Body;
    use crate::model::{
        DocumentRefs, DocumentsDefinition, EnvelopeDefinition, EnvelopeIdsRequest, EnvelopeUpdate,
    };
    use crate::recipients::{RecipientRef, RecipientsInput};
    use crate::same::LOOKED_AT;
    use crate::tabs::TabsBody;
    use crate::views::ViewRequest;

    /// `body` as an envelope definition, or none if it has a double.
    fn read(body: &str) -> Option<String> {
        let read = canonical(body.as_bytes(), ContractType::EnvelopeDefinition).ok()?;
        Some(String::from_utf8(read.into_owned()).unwrap())
    }

    /// `notification` in an envelope's body is read as any JSON first, so its
    /// names are only compared as the body of its own operation.
    #[test]
    fn both_notification_types_have_the_same_fields() {
        let same = ContractType::Notification.fields();
        assert!(!same.is_empty());
        assert_eq!(ContractType::EnvelopeNotificationRequest.fields(), same);
    }

    /// Every operation with a JSON body, with the type its body is read into.
    /// An operation that the contract gets must be added here.
    #[test]
    fn each_body_is_read_as_the_contracts_type() {
        fn of<T: RequestBody>(operation: &str, unknown: &mut BTreeSet<String>) -> (String, String) {
            unknown.extend(walk::unknown::<T>());
            (operation.to_owned(), format!("{:?}", T::CONTRACT))
        }
        let mut unknown = BTreeSet::new();
        let mut ours = vec![
            of::<super::BulkSendBatchRequest>(
                "BulkSendV2Batch_PutBulkSendBatchStatus",
                &mut unknown,
            ),
            of::<super::BulkSendBatchActionRequest>(
                "BulkSendV2Batch_PutBulkSendBatchAction",
                &mut unknown,
            ),
            of::<crate::bulk::ListInput>("BulkSendV2CRUD_PostBulkSendList", &mut unknown),
            of::<crate::bulk::ListInput>("BulkSendV2CRUD_PutBulkSendList", &mut unknown),
            of::<super::BulkSendRequest>("BulkSendV2Send_PostBulkSendRequest", &mut unknown),
            of::<super::BulkSendRequest>("BulkSendV2Test_PostBulkSendTestRequest", &mut unknown),
            of::<super::EnvelopeNotificationRequest>(
                "Notification_PutEnvelopesEnvelopeIdNotification",
                &mut unknown,
            ),
            of::<super::DocumentVisibilityList>(
                "Recipients_PutRecipientDocumentVisibility",
                &mut unknown,
            ),
            of::<super::DocumentVisibilityList>(
                "Recipients_PutRecipientsDocumentVisibility",
                &mut unknown,
            ),
            of::<super::Workflow>(
                "EnvelopeWorkflowDefinitionV2_PutEnvelopeWorkflowDefinition",
                &mut unknown,
            ),
            of::<super::ScheduledSending>(
                "EnvelopeWorkflowScheduledSending_PutEnvelopeScheduledSendingDefinition",
                &mut unknown,
            ),
            of::<super::WorkflowStep>(
                "EnvelopeWorkflowStep_PostEnvelopeWorkflowStepDefinition",
                &mut unknown,
            ),
            of::<super::WorkflowStep>(
                "EnvelopeWorkflowStep_PutEnvelopeWorkflowStepDefinition",
                &mut unknown,
            ),
            of::<super::DelayedRouting>(
                "EnvelopeWorkflowDelayedRouting_PutEnvelopeDelayedRoutingDefinition",
                &mut unknown,
            ),
            of::<super::NotificationDefaults>(
                "NotificationDefaults_PutNotificationDefaults",
                &mut unknown,
            ),
            of::<ConfigInput>("Connect_PostConnectConfiguration", &mut unknown),
            of::<ConfigInput>("Connect_PutConnectConfiguration", &mut unknown),
            of::<DisclosureInput>("ConsumerDisclosure_PutConsumerDisclosure", &mut unknown),
            of::<CustomFieldsInput<CustomFieldRef>>(
                "CustomFields_DeleteCustomFields",
                &mut unknown,
            ),
            of::<CustomFieldsInput>("CustomFields_PostCustomFields", &mut unknown),
            of::<CustomFieldsInput>("CustomFields_PutCustomFields", &mut unknown),
            of::<DocumentRefs>("Documents_DeleteDocuments", &mut unknown),
            of::<DocumentsDefinition>("Documents_PutDocuments", &mut unknown),
            of::<crate::html_definition::HtmlDefinitionInput>(
                "ResponsiveHtml_PostResponsiveHtmlPreview",
                &mut unknown,
            ),
            of::<crate::html_definition::HtmlDefinitionInput>(
                "ResponsiveHtml_PostDocumentResponsiveHtmlPreview",
                &mut unknown,
            ),
            of::<EnvelopeDefinition>("Envelopes_PostEnvelopes", &mut unknown),
            of::<EnvelopeUpdate>("Envelopes_PutEnvelope", &mut unknown),
            of::<EnvelopeIdsRequest>("Envelopes_PutStatus", &mut unknown),
            of::<FoldersRequest>("Folders_PutFolderById", &mut unknown),
            of::<RecipientsInput<RecipientRef>>("Recipients_DeleteRecipients", &mut unknown),
            of::<RecipientsInput>("Recipients_PostRecipients", &mut unknown),
            of::<RecipientsInput>("Recipients_PutRecipients", &mut unknown),
            // Its names are compared in `crate::tabs`, as it is read as a value.
            of::<TabsBody>("Recipients_DeleteRecipientTabs", &mut unknown),
            of::<TabsBody>("Recipients_PostRecipientTabs", &mut unknown),
            of::<TabsBody>("Recipients_PutRecipientTabs", &mut unknown),
            of::<ViewRequest>("Views_PostEnvelopeRecipientView", &mut unknown),
            of::<crate::templates::EnvelopeTemplateInput>("Templates_PostTemplates", &mut unknown),
            of::<crate::templates::TemplateUpdate>("Templates_PutTemplate", &mut unknown),
            of::<DocumentsDefinition>("Documents_PutTemplateDocuments", &mut unknown),
            of::<DocumentRefs>("Documents_DeleteTemplateDocuments", &mut unknown),
            of::<DocumentsDefinition>("Documents_PutTemplateDocument", &mut unknown),
            of::<crate::templates::TemplateRecipientsInput>(
                "Recipients_PostTemplateRecipients",
                &mut unknown,
            ),
            of::<crate::templates::TemplateRecipientsInput>(
                "Recipients_PutTemplateRecipients",
                &mut unknown,
            ),
            of::<crate::templates::TemplateRecipientsInput>(
                "Recipients_DeleteTemplateRecipients",
                &mut unknown,
            ),
            of::<crate::templates::TemplateRecipientsInput>(
                "Recipients_DeleteTemplateRecipient",
                &mut unknown,
            ),
            of::<crate::templates::TemplateTabsInput>(
                "Recipients_PostTemplateRecipientTabs",
                &mut unknown,
            ),
            of::<crate::templates::TemplateTabsInput>(
                "Recipients_PutTemplateRecipientTabs",
                &mut unknown,
            ),
            of::<crate::templates::TemplateTabsInput>(
                "Recipients_DeleteTemplateRecipientTabs",
                &mut unknown,
            ),
            of::<crate::templates::TemplateCustomFieldsInput>(
                "CustomFields_PostTemplateCustomFields",
                &mut unknown,
            ),
            of::<crate::templates::TemplateCustomFieldsInput>(
                "CustomFields_PutTemplateCustomFields",
                &mut unknown,
            ),
            of::<crate::templates::TemplateCustomFieldsInput<CustomFieldRef>>(
                "CustomFields_DeleteTemplateCustomFields",
                &mut unknown,
            ),
            of::<crate::views::ConsoleView>("Views_PostAccountConsoleView", &mut unknown),
            of::<crate::views::EnvelopeView>("Views_PostEnvelopeSenderView", &mut unknown),
            of::<crate::views::EnvelopeView>("Views_PostEnvelopeEditView", &mut unknown),
            of::<crate::views::EnvelopeView>("Views_PostEnvelopeCorrectView", &mut unknown),
            of::<super::AccountSettings>("Settings_PutSettings", &mut unknown),
            of::<super::UserAuthorizationCreateRequest>(
                "UserAuthorization_CreateUserAuthorization",
                &mut unknown,
            ),
            of::<super::UserAuthorizationUpdateRequest>(
                "UserAuthorization_UpdateUserAuthorization",
                &mut unknown,
            ),
            of::<super::UserAuthorizationsRequest>(
                "UserAuthorizations_PostUserAuthorizations",
                &mut unknown,
            ),
            of::<super::UserAuthorizationsDeleteRequest>(
                "UserAuthorizations_DeleteUserAuthorizations",
                &mut unknown,
            ),
            of::<super::NewUsersDefinition>("Users_PostUsers", &mut unknown),
            of::<super::UserInformationList>("Users_PutUsers", &mut unknown),
            of::<super::UserInfoList>("Users_DeleteUsers", &mut unknown),
            of::<super::UserInformation>("User_PutUser", &mut unknown),
            of::<super::Brand>("Brands_PostBrands", &mut unknown),
            of::<super::Brand>("Brand_PutBrand", &mut unknown),
            of::<super::BrandsRequest>("Brands_DeleteBrands", &mut unknown),
            of::<super::BrandsRequest>("Brands_DeleteGroupBrands", &mut unknown),
            of::<super::BrandsRequest>("Brands_PutGroupBrands", &mut unknown),
            of::<super::SigningGroupInformation>("SigningGroups_PutSigningGroups", &mut unknown),
            of::<super::SigningGroupInformation>("SigningGroups_PostSigningGroups", &mut unknown),
            of::<super::SigningGroupInformation>("SigningGroups_DeleteSigningGroups", &mut unknown),
            of::<super::SigningGroup>("SigningGroups_PutSigningGroup", &mut unknown),
            of::<super::SigningGroupUsers>("SigningGroups_PutSigningGroupUsers", &mut unknown),
            of::<super::SigningGroupUsers>("SigningGroups_DeleteSigningGroupUsers", &mut unknown),
            of::<super::GroupInformation>("Groups_PostGroups", &mut unknown),
            of::<super::GroupInformation>("Groups_PutGroups", &mut unknown),
            of::<super::GroupInformation>("Groups_DeleteGroups", &mut unknown),
            of::<super::UserInfoList>("Groups_PutGroupUsers", &mut unknown),
            of::<super::UserInfoList>("Groups_DeleteGroupUsers", &mut unknown),
            of::<super::PermissionProfile>(
                "PermissionProfiles_PostPermissionProfiles",
                &mut unknown,
            ),
            of::<super::PermissionProfile>(
                "PermissionProfiles_PutPermissionProfiles",
                &mut unknown,
            ),
            of::<super::TabSettings>("TabSettings_PutSettings", &mut unknown),
            of::<super::PasswordRules>(
                "AccountPasswordRules_PutAccountPasswordRules",
                &mut unknown,
            ),
            of::<super::AccountCustomField>(
                "AccountCustomFields_PostAccountCustomFields",
                &mut unknown,
            ),
            of::<super::AccountCustomField>(
                "AccountCustomFields_PutAccountCustomFields",
                &mut unknown,
            ),
        ];
        ours.sort();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../api/esignature.yaml");
        let theirs: Vec<_> = signxline_apitool::Contract::load(&path)
            .unwrap()
            .request_bodies()
            .into_iter()
            .map(|(operation, body)| (operation, signxline_apitool::variant(&body)))
            .collect();
        assert_eq!(ours, theirs);
        // One type reads both kinds of custom field, and only a list has items.
        // One reads all recipients too, where only an in-person signer has a host,
        // and the tabs of a certified delivery are ignored.
        let mut expected = vec![
            "CertifiedDelivery.tabs".to_owned(),
            // The host gets the invitation. We read these to refuse delivery to a guest.
            "InPersonSigner.additionalNotifications".to_owned(),
            "InPersonSigner.phoneNumber".to_owned(),
            "TextCustomField.listItems".to_owned(),
        ];
        for other in ["CarbonCopy", "CertifiedDelivery", "Signer"] {
            expected.extend(
                [
                    "hostEmail",
                    "hostName",
                    "inPersonSigningType",
                    "signerEmail",
                    "signerName",
                ]
                .map(|field| format!("{other}.{field}")),
            );
        }
        expected.sort();
        assert_eq!(Vec::from_iter(unknown), expected);
    }

    #[test]
    fn names_get_the_contracts_spelling() {
        for (body, expected) in [
            (r#"{"STATUS": "Sent"}"#, r#"{"status": "Sent"}"#),
            (r#"{ "\u0053tatus" :1}"#, r#"{ "status" :1}"#),
            // Spelled right, but with an escape.
            (r#"{"stat\u0075s": 1}"#, r#"{"status": 1}"#),
            (
                r#"{"Documents":[{"DocumentId":1},{"NAME":"a"}],"EmailSubject":"b"}"#,
                r#"{"documents":[{"documentId":1},{"name":"a"}],"emailSubject":"b"}"#,
            ),
            (
                r#"{"recipients":{"Signers":[{"Tabs":{"SignHereTabs":[{"XPosition":"1"}]}}]}}"#,
                r#"{"recipients":{"signers":[{"tabs":{"signHereTabs":[{"xPosition":"1"}]}}]}}"#,
            ),
            // Three types deep, below a field that nothing here reads.
            (
                r#"{"powerForm":{"Recipients":[{"RoleName":"a"}],"Name":"b"}}"#,
                r#"{"powerForm":{"recipients":[{"roleName":"a"}],"name":"b"}}"#,
            ),
        ] {
            assert_eq!(read(body).as_deref(), Some(expected));
        }
    }

    #[test]
    fn values_are_untouched() {
        for body in [
            // Names the contract doesn't have, and what is below them.
            r#"{"MadeUp": {"Status": 1, "status": 2}, "Zwölf": [{"Name": "x"}]}"#,
            // A name of another type.
            r#"{"DocumentId": 1, "documents": [{"EmailSubject": "x"}]}"#,
            // Below a plain field and in a list of plain values.
            r#"{"status": {"Status": 1, "status": 2}}"#,
            r#"{"envelopeId": [{"Status": {"Name": 1}}]}"#,
            // An object where the contract has a list, and the reverse.
            r#"{"documents": {"DocumentId": 1}, "recipients": [{"Signers": []}]}"#,
            r#"{"documents": [[{"DocumentId": 1}]]}"#,
            // Values that look like names, and numbers in every form.
            r#"{"status": "Status", "emailSubject": "{\"Status\": \\\"", "documents": ["Name"]}"#,
            "{\"x\":\t[1.50, 1e400, -0, 123456789012345678901234567890, 0.1000]\r\n}",
            r#"{"x": "\u0053\ud83d\ude00é", "\u0059": null, "\ud800": 1, "\ud800": 2}"#,
            // No JSON, and nothing made of it.
            r#"{"status": "a"#,
            r#"{"status"#,
            r#"{"status": "a\"#,
            r#"{},{"Status": 1}"#,
            "",
        ] {
            assert_eq!(read(body).as_deref(), Some(body));
        }
        // Not even copied, if there is nothing to change.
        let body = br#"{"status": "sent", "documents": [{"name": "Name"}]}"#;
        assert!(matches!(
            canonical(body, ContractType::EnvelopeDefinition),
            Ok(Cow::Borrowed(_))
        ));
        // A name that is no UTF-8 is copied too.
        let body = b"{\"Status\xff\": 1, \"x\": \"\xff\"}";
        assert_eq!(
            canonical(body, ContractType::EnvelopeDefinition).unwrap(),
            &body[..]
        );
    }

    /// Keys that the caller chose may differ in case only; equal ones are a
    /// double there too.
    #[test]
    fn a_map_of_the_callers_keys() {
        assert!(read(r#"{"x": {"a": 1, "A": 2}}"#).is_some());
        assert!(read(r#"{"x": {"a": 1, "a": 2}}"#).is_none());
        assert!(read(r#"{"x": {"a": 1, "\u0061": 2}}"#).is_none());
        assert_eq!(
            read(r#"{"x": {"a": 1, "A": 1, "\u0061": 1}}"#).as_deref(),
            Some(r#"{"x": {"a": 1, "A": 1}}"#)
        );
        // The same name in two objects is no double.
        assert!(read(r#"{"x": {"a": {"a": 1}, "b": {"a": 1}}, "a": {"a": 1}}"#).is_some());
        assert!(read(r#"{"documents": [{"name": 1}, {"Name": 1}], "x": "x"}"#).is_some());
    }

    #[test]
    fn a_double_ends_the_reading() {
        let double = canonical(
            br#"{"Status": "a", "x": 1, "status": "b", "x": 1}"#,
            ContractType::EnvelopeDefinition,
        );
        assert_eq!(
            double,
            Err(Refused {
                read: Cow::Borrowed(br#"{"status": "a", "x": 1, "status""#)
            })
        );
    }

    /// An object with many names is looked through in another way.
    #[test]
    fn doubles_among_many_names() {
        for count in [1, 15, 16, 17, 18, 1000] {
            let mut body = "{".to_owned();
            for i in 0..count {
                // Objects inside, small and large, with names of their own.
                body += &format!(r#""Name{i}": {{"a": 1, "x": {{"Name{i}": 1}}}}, "#);
            }
            for last in [0, count / 2, count - 1] {
                assert!(read(&format!(r#"{body}"naME{last}": 1}}"#)).is_none());
                let same = format!(r#"{{"x": {{"Name{last}": 1}}, "a": 1}}"#);
                assert_eq!(
                    read(&format!(r#"{body}"b": 1, "naME{last}": {same}}}"#)),
                    Some(format!(r#"{body}"b": 1}}"#))
                );
            }
            assert!(read(&format!(r#"{body}"b": {body}"b": 1}}, "c": 1}}"#)).is_some());
            assert!(read(&format!(r#"{body}"b": {body}"b": 1}}, "NAME0": 1}}"#)).is_none());
        }
    }

    /// Whether `a` and `b`, as values of the same name, are the same.
    fn same(a: &str, b: &str) -> bool {
        let [there, back] = [(a, b), (b, a)].map(|(a, b)| {
            let read = read(&format!(r#"{{"x": {a}, "y": 0, "X" :{b} }}"#));
            if let Some(read) = &read {
                assert!(
                    read.starts_with(r#"{"x": "#) && read.ends_with(r#", "y": 0}"#),
                    "{read}"
                );
            }
            read.is_some()
        });
        assert_eq!(there, back, "{a} and {b}");
        there
    }

    #[test]
    fn the_same_value_is_kept_once() {
        for (body, expected) in [
            // The Java SDK's form.
            (
                r#"{"recipients":{"signers":[{"tabs":{"signHereTabs":[{"xposition":"75","yposition":"572","name":"a","xPosition":"75","yPosition":"572"}]}}]},"usigState":"a","uSigState":"a"}"#,
                r#"{"recipients":{"signers":[{"tabs":{"signHereTabs":[{"xPosition":"75","yPosition":"572","name":"a"}]}}]},"uSigState":"a"}"#,
            ),
            (r#"{"status": 1, "status": 1}"#, r#"{"status": 1}"#),
            (
                "{\"madeUp\" : null ,\r\n\"madeup\" : null , \"MADEUP\":null\t, \"a\": 1}",
                "{\"madeUp\" : null , \"a\": 1}",
            ),
            // Repeats inside of repeats.
            (
                r#"{"documents": [{"name": "a", "Name": "a"}], "a": 1, "DOCUMENTS": [{"NAME": "\u0061"}]}"#,
                r#"{"documents": [{"name": "a"}], "a": 1}"#,
            ),
        ] {
            assert_eq!(read(body).as_deref(), Some(expected));
        }
    }

    #[test]
    fn what_is_the_same() {
        for (a, b) in [
            ("null", "null"),
            ("1.50", " 1.50\n"),
            (r#""\u0041\/\n""#, r#""A/\u000A""#),
            ("[]", "[ ]"),
            ("{}", "{\n}"),
            (r#"[1, [2, {"a": [{}]}], 3]"#, r#"[1,[2,{"a":[{}]}],3]"#),
            (
                r#"{"a": 1, "b": {"c": [1, {"d": 1, "e": 2}], "f": {}}}"#,
                r#"{"b": {"f": {}, "c": [1, {"\u0065": 2, "d": 1}]}, "a": 1}"#,
            ),
            // After the rule was applied inside.
            (r#"{"a": 1, "b": 2, "a": 1}"#, r#"{"b": 2, "a": 1}"#),
            (r#""\ud800""#, r#""\ud800""#),
        ] {
            assert!(same(a, b), "{a} and {b}");
        }
        for (a, b) in [
            (r#""75""#, "75"),
            ("1", "1.0"),
            ("1", "10"),
            ("100", "1e2"),
            ("0", "-0"),
            ("1e400", "1e401"),
            ("9007199254740993", "9007199254740992"),
            ("null", r#""""#),
            ("null", "false"),
            ("true", r#""true""#),
            (r#""a""#, r#""A""#),
            (r#""a""#, r#""a ""#),
            // The same letter in two forms of Unicode.
            (r#""\u00e9""#, r#""e\u0301""#),
            ("[]", "{}"),
            ("[]", "[[]]"),
            ("[]", "[null]"),
            ("[1, 2]", "[2, 1]"),
            ("[1, 2]", "[1, 2, 3]"),
            ("[[1], 2]", "[[1, 2]]"),
            ("{}", r#"{"a": null}"#),
            (r#"{"a": 1}"#, r#"{"A": 1}"#),
            (r#"{"a": 1, "b": 2}"#, r#"{"a": 2, "b": 1}"#),
            (r#"{"a": {"b": 1}, "c": 1}"#, r#"{"a": {"b": 1, "c": 1}}"#),
            // Text that no reader could take, in two spellings.
            (r#""\ud800""#, r#""\uD800""#),
        ] {
            assert!(!same(a, b), "{a} and {b}");
        }
        // All of them, not only two.
        assert!(read(r#"{"x": 1, "x": 1, "X": 1}"#).is_some());
        assert!(read(r#"{"x": 1, "x": 1, "X": 2}"#).is_none());
        assert!(read(r#"{"x": 1, "x": 2, "X": 1}"#).is_none());
    }

    /// Leaving a repeat out never makes JSON of what is none.
    #[test]
    fn the_fuzzers_check() {
        let of = <EnvelopeDefinition as RequestBody>::CONTRACT;
        for json in [
            r#"{"$serde_json::private::RawValue":"1"}"#,
            r#"{"$serde_json::private::RawValue":"{"}"#,
            r#"{"$serde_json::private::Number":"1"}"#,
            r#"{"emailBlurb":"a","emailBlurb"b"#,
            r#"[{"a":1,"A":2.5,"b":[null,true,-1,"x"]},{"a":{}}]"#,
        ] {
            super::fuzz(json.as_bytes(), of);
        }
        let twice = |json| {
            std::panic::catch_unwind(|| serde_json::from_str::<super::NoNameTwice>(json).is_ok())
        };
        assert!(twice(r#"[{"a":1},{"a":1,"b":{"a":1}}]"#).is_ok());
        assert!(twice(r#"[{"a":1,"\u0061":1}]"#).is_err());
    }

    #[test]
    fn no_json_stays_no_json() {
        for body in [
            r#"{"a": 1 "a": 1}"#,
            r#"{"a": 1,, "a": 1}"#,
            r#"{"a": 1, x "a": 1}"#,
            r#"{"a": 1, "a" 1}"#,
            r#"{"a": 1, "a":: 1}"#,
            r#"{"a" 1, "a": 1}"#,
            r#"{"a": 1, "a": 1]"#,
            r#"{"a": 1, "a": 1"#,
            r#"{"a": 1, "a": "#,
            r#"{"a": 1, "a""#,
            r#"{"a": 1, "a": 1,}"#,
            r#"{"a": 1, "a": }"#,
            r#"{"a": , "a": }"#,
            r#"{"a": 01, "a": 01}"#,
            r#"{"a": 1, "a": 1 2}"#,
            r#"{"a": 1 2, "a": 1}"#,
            r#"{"a": 1, "a": 1, "b": 1  2}"#,
            r#"{"a": 1, "b", "a": 1}"#,
            r#"{"a": [1}, "a": [1}}"#,
            r#"{"a": [1,], "a": [1,]}"#,
            r#"{"a": {1}, "a": {1}}"#,
            r#"{"a": "\x", "a": "\x"}"#,
            // A form feed is no white space in JSON.
            "{\"a\": 1, \x0c\"a\": 1}",
            "{\"a\": 1, \"a\"\x0c: 1}",
            "{\"a\": 1, \"a\": 1\x0c}",
            "{\"a\": 1, \"a\": 1, \"b\": \x0c 1}",
        ] {
            let read = canonical(body.as_bytes(), ContractType::EnvelopeDefinition)
                .unwrap_or_else(|refused| refused.read);
            let is_json = serde_json::from_slice::<serde::de::IgnoredAny>(&read).is_ok();
            assert!(!is_json, "{body}: {}", String::from_utf8_lossy(&read));
        }
    }

    /// What a made-up body means, to compare with what `canonical` makes of it.
    #[derive(Clone, Debug, PartialEq)]
    enum Meaning {
        Plain(&'static str),
        List(Vec<Meaning>),
        Object(BTreeMap<&'static str, Meaning>),
    }

    impl From<&Value> for Meaning {
        fn from(value: &Value) -> Self {
            match value {
                Value::Array(items) => Meaning::List(items.iter().map(Meaning::from).collect()),
                Value::Object(fields) => {
                    let name = |name: &str| if name == "p" { "p" } else { "q" };
                    let fields = fields.iter().map(|(n, v)| (name(n), v.into()));
                    Meaning::Object(fields.collect())
                }
                Value::String(_) => Meaning::Plain("a"),
                _ => Meaning::Plain("1"),
            }
        }
    }

    /// A made-up value as text, and its meaning: none if a repeat in it
    /// differs.
    fn made_up(next: &mut impl FnMut(usize) -> usize, depth: usize) -> (String, Option<Meaning>) {
        let space = [" ", "", "\n\t", "        "][next(4)];
        let kind = if depth == 0 { next(3) } else { next(9) };
        match kind {
            0..3 => {
                let (text, plain) = [("1", "1"), (r#""a""#, "a"), (r#""\u0061""#, "a")][kind];
                (format!("{space}{text}{space}"), Some(Meaning::Plain(plain)))
            }
            3..5 => {
                let count = next(3);
                let items = (0..count).map(|_| made_up(next, depth - 1));
                let (texts, items): (Vec<_>, Vec<_>) = items.unzip();
                let items: Option<_> = items.into_iter().collect();
                (
                    format!("[{space}{}]{space}", texts.join(",")),
                    items.map(Meaning::List),
                )
            }
            _ => {
                let mut texts = Vec::new();
                let mut values: Vec<(&str, String, Option<Meaning>)> = Vec::new();
                let mut fields = Some(BTreeMap::new());
                for _ in 0..next(5) {
                    let (name, spelled) = [("p", "p"), ("q", "q"), ("q", r"\u0071")][next(3)];
                    // Often the same again: made up anew, few would be equal.
                    let before = values.iter().find(|(n, ..)| *n == name).cloned();
                    let (text, value) = match before {
                        Some((_, text, value)) if next(8) > 0 => (text, value),
                        _ => made_up(next, depth - 1),
                    };
                    texts.push(format!(r#"{space}"{spelled}"{space}:{text}"#));
                    fields = fields.zip(value.clone()).and_then(|(mut fields, value)| {
                        let before = fields.insert(name, value.clone());
                        before
                            .is_none_or(|before| before == value)
                            .then_some(fields)
                    });
                    values.push((name, text, value));
                }
                (
                    format!("{{{space}{}}}{space}", texts.join(",")),
                    fields.map(Meaning::Object),
                )
            }
        }
    }

    #[test]
    fn made_up_bodies() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state >> 33).unwrap() % below
        };
        let (mut kept, mut refused, mut shorter) = (0, 0, 0);
        for _ in 0..20_000 {
            let (text, meaning) = made_up(&mut next, 5);
            let body = format!(r#"{{"x":{text}}}"#);
            let once = read(&body);
            assert_eq!(once.is_some(), meaning.is_some(), "{body}");
            let (Some(once), Some(meaning)) = (once, meaning) else {
                refused += 1;
                continue;
            };
            let value: Value = serde_json::from_str(&once).unwrap();
            assert_eq!(Meaning::from(&value["x"]), meaning, "{body}");
            // Each name is there once: a map drops none.
            let names = |text: &str| text.matches(':').count();
            assert_eq!(names(&value.to_string()), names(&once), "{body}");
            assert_eq!(read(&once).as_ref(), Some(&once));
            shorter += usize::from(names(&once) < names(&body));
            kept += 1;
        }
        assert!(
            kept > 5000 && refused > 500 && shorter > 1000,
            "{kept} {refused} {shorter}"
        );
    }

    /// Gives `each` bodies made to take long, of `size` bytes or a little less,
    /// with what each is and whether it is accepted.
    fn hostile(size: usize, mut each: impl FnMut(&str, &str, bool)) {
        let mut each = |what: &str, body: String, is_kept: bool| {
            assert!(
                (size / 10 * 9..=size).contains(&body.len()),
                "{what}: {}",
                body.len()
            );
            each(what, &body, is_kept);
        };
        let twice = |a: &str, b: &str| format!(r#"{{"x":{a},"x":{b}}}"#);
        // The fields `names`, and the same in the other order.
        let turned = |names: Vec<String>| {
            let object = |names: &mut dyn Iterator<Item = &String>| {
                let mut object = "{".to_owned();
                for name in names {
                    object += &format!(r#""{name}":1,"#);
                }
                object.pop();
                object + "}"
            };
            let there = object(&mut names.iter());
            twice(&there, &object(&mut names.iter().rev()))
        };

        // Where the limits leave fewer parts than fit in `size`, the parts are
        // longer.
        let count = ((size / 2 - 16) / 8).min((MAX_VALUES - 20) / 4);
        let short = r#","x":[1]"#.repeat(count);
        let spaces = " ".repeat(size - short.len() - 9);
        each(
            "a long value and many short ones",
            format!(r#"{{"x":[1{spaces}]{short}}}"#),
            true,
        );
        drop(spaces);
        let count = ((size - 2) / 6).min(MAX_VALUES / 2 - 1);
        let field = format!(r#","X":{}"#, "1".repeat((size - 2) / count - 5));
        each(
            "many equal ones",
            format!("{{{}}}", &field.repeat(count)[1..]),
            true,
        );
        // `twice` adds 11 bytes, and 5 to what is counted.
        let levels = (size / 32).min(MAX_VALUES / 6).ilog2();
        let mut nested = "1".repeat((size >> levels) - 11);
        for _ in 0..levels {
            nested = twice(&nested, &nested);
        }
        each("repeats in repeats", nested, true);
        // Each level compares again what is left of the long value.
        let added = |levels: usize| 14 * levels + 3 * levels * levels;
        let levels = (1..900).take_while(|l| added(*l) < size / 2).last();
        let levels = levels.unwrap();
        let mut long = format!("[1{}]", " ".repeat(size - added(levels) - 3));
        let mut short = "[1]".to_owned();
        for _ in 0..levels {
            long = twice(&long, &short);
            short = format!(r#"{{"x":{short}}}"#);
        }
        each("a long value on many levels", long, true);
        // A list of `count` items, each `levels` deep.
        let deep = |per_level: usize, values: usize| {
            let all =
                ((size / 2 - 40 - size / 1000) / per_level).min((MAX_VALUES / 2 - 10_000) / values);
            let levels = all.min(900);
            let count = all / levels;
            (levels, count, (size / 2 - 40) / count - 1)
        };
        let list = |item: String, count: usize| {
            let mut list = format!("[{}", format!("{item},").repeat(count));
            list.pop();
            list + "]"
        };
        let (levels, count, bytes) = deep(12, 5);
        let a = "1".repeat((bytes - 1) / levels - 11);
        let there = format!(
            "{}1{}",
            format!(r#"{{"a":{a},"b":"#).repeat(levels),
            "}".repeat(levels)
        );
        let back = format!(
            "{}1{}",
            r#"{"b":"#.repeat(levels),
            format!(r#","a":{a}}}"#).repeat(levels)
        );
        let body = twice(&list(there, count), &list(back, count));
        each("another order on each level", body, true);
        let (levels, count, bytes) = deep(2, 2);
        let lists = |space| {
            let inner = "1".repeat((bytes - 2 * levels).saturating_sub(1).max(1));
            let item = format!("{}{space}{inner}{}", "[".repeat(levels), "]".repeat(levels));
            list(item, count)
        };
        each("lists in lists", twice(&lists(""), &lists(" ")), true);
        let count = ((size / 2 - 16) / 14).min((MAX_VALUES / 2 - 100) / 6);
        let one = "1".repeat((size / 2 - 16) / count - 13);
        let body = twice(
            &list(format!(r#"{{"":{one},"a":1}}"#), count),
            &list(format!(r#"{{"a":1,"":{one}}}"#), count),
        );
        each("many small objects", body, true);

        let names = |count: usize, start: &str, width: usize| -> Vec<String> {
            (0..count).map(|i| format!("{start}{i:0width$}")).collect()
        };
        let count = ((size - 20) / 26).min((MAX_VALUES - 100) / 4);
        let width = (size / 2 - 10) / count - 5;
        each(
            "many names in another order",
            turned(names(count, "", width)),
            true,
        );
        let start = "z".repeat(1000);
        each(
            "names that start alike",
            turned(names((size - 20) / 2026, &start, 8)),
            true,
        );
        // At least a quarter of the body is one name, in each of the two values.
        let count = ((size / 4 - 20) / 13).min(MAX_VALUES / 4 - 100);
        let mut some = names(count, "", 8);
        some.insert(0, "z".repeat(size / 2 - 20 - 13 * count));
        each("a long name among short ones", turned(some), true);

        let document = "QUJD".repeat((size - 100) / 8);
        for (what, a, b) in [
            ("two equal documents", "A", "A"),
            ("two documents", "A", "B"),
        ] {
            let body = format!(
                r#"{{"documents":[{{"documentBase64":"{document}{a}"}}],"Documents":[{{"DocumentBase64":"{document}{b}"}}]}}"#
            );
            each(what, body, a == b);
        }
    }

    /// Comparing looks at no more than a fixed multiple of a body's bytes, times
    /// the logarithm of its length for sorting. This counts them, because a time
    /// would depend on the machine.
    #[test]
    fn hostile_repeats_take_bounded_work() {
        let mut over = Vec::new();
        for size in [20_000, 200_000] {
            hostile(size, |what, body, is_kept| {
                LOOKED_AT.set(0);
                let read = canonical(body.as_bytes(), ContractType::EnvelopeDefinition);
                let looked_at = LOOKED_AT.get();
                assert_eq!(read.is_ok(), is_kept, "{what}");
                let times = looked_at / body.len();
                println!("{what}: {} bytes, each {times} times", body.len());
                if looked_at > body.len() * (12 + body.len().ilog2() as usize) {
                    over.push(format!("{what}: {} bytes, each {times} times", body.len()));
                }
            });
        }
        assert!(over.is_empty(), "{over:#?}");
    }

    /// How long the same bodies take, and some more that fill memory. To
    /// measure, run this alone with `--release`, `--ignored` and `--nocapture`.
    /// The size is that of the largest body a server takes by default;
    /// `SIGNXLINE_TEST_BODY_BYTES` gives another.
    #[test]
    #[ignore = "speed: run by hand"]
    fn hostile_repeats_speed() {
        let size = std::env::var("SIGNXLINE_TEST_BODY_BYTES");
        let size = size.map_or(140_858_709, |size| size.parse().unwrap());
        let show = |what: &str, body: &str| {
            let start = Instant::now();
            let read = Body::new(body.as_bytes(), ContractType::EnvelopeDefinition);
            let ok = read.is_ok_and(|read| {
                let checked = crate::fields::check_fields_of(&read, false);
                checked.is_ok() && read.parse::<EnvelopeDefinition>().is_ok()
            });
            let took = start.elapsed();
            println!("{what}: {} bytes, accepted: {ok}, {took:?}", body.len());
        };
        hostile(size, |what, body, _| show(what, body));
        let fill = |before: &str, item: &str, values: usize, after: &str| {
            let items = item.repeat((MAX_VALUES - 20) / values);
            let long = "z".repeat(size - before.len() - items.len() - after.len());
            format!("{before}{items}{}", after.replacen('?', &long, 1))
        };
        show(
            // The text is copied, for the name.
            "many recipients",
            &fill(
                r#"{"Recipients":{"signers":["#,
                "{},",
                2,
                r#"{}]},"x":"?"}"#,
            ),
        );
        let recipient = r#"{"name":"a","email":"b","tabs":{},"note":"c"},"#;
        show(
            "many recipients with texts",
            &fill(
                r#"{"recipients":{"signers":["#,
                recipient,
                11,
                r#"{}]},"x":"?"}"#,
            ),
        );
        let count = MAX_VALUES / 2 - 10;
        let width = size / count - 6;
        let names = (0..count).map(|i| format!(r#""{i:0width$}":1,"#));
        let names: String = names.collect();
        show("many names, no repeat", &format!(r#"{{{names}"x":1}}"#));
        drop(names);
        // The least that is refused for its values.
        show(
            "too many values",
            &format!("{{\"x\":[{}1]}}", "1,".repeat(MAX_VALUES)),
        );
    }

    /// The text that a refused body was read up to.
    fn refused(body: &str) -> usize {
        let read = canonical(body.as_bytes(), ContractType::EnvelopeDefinition);
        read.expect_err("the body is refused").read.len()
    }

    /// Nothing more is read once a body is nested too deep.
    #[test]
    fn levels_have_a_limit() {
        for (open, close, levels) in [("[", "]", 1), (r#"{"a":"#, "}", 1), (r#"[{"a":"#, "}]", 2)] {
            for name in ["x", "Notification"] {
                let nested = |count: usize| {
                    let (open, close) = (open.repeat(count), close.repeat(count));
                    format!(r#"{{"{name}":{open}1{close}}}"#)
                };
                // The body itself is a level.
                let most = (MAX_LEVELS - 1) / levels;
                assert!(read(&nested(most)).is_some(), "{open}");
                assert!(read(&nested(most + 1)).is_none(), "{open}");
                assert!(refused(&nested(100_000)) < 10 * MAX_LEVELS);
                // Side by side, there may be more.
                let many = format!("[{0},{0}]", nested(most - 2));
                assert!(read(&format!(r#"{{"x":{many}}}"#)).is_some());
            }
        }
    }

    /// Nothing more is read once a body has too many names and values.
    #[test]
    fn values_have_a_limit() {
        // What comes before, and an item with how much it counts.
        for (before, item, counts, after) in [
            // The body is a value and an object, and has a name with a list.
            (r#"{"x":["#, "1,", 1, "1]}"),
            (r#"{"x":["#, "[],", 2, "1]}"),
            (r#"{"recipients":{"signers":["#, "{},", 2, "{}]}}"),
            (r#"{"x":["#, r#"{"a":1},"#, 4, "1]}"),
            // Repeats count too, though each is dropped.
            ("{", r#""x":1,"#, 2, r#""x":1}"#),
        ] {
            let items = |count: usize| format!("{before}{}{after}", item.repeat(count));
            let most = MAX_VALUES / counts;
            assert!(read(&items(most - 10)).is_some(), "{item}");
            let read = refused(&items(most + 1000));
            assert!(read <= before.len() + item.len() * (most + 1), "{item}");
        }
        // A text is one value, however long.
        let text = "QUJD".repeat(MAX_VALUES);
        let body = format!(r#"{{"documents":[{{"documentBase64":"{text}"}}]}}"#);
        assert!(read(&body).is_some());
        // An error of type before the limit is still the one that is given.
        let body = format!(r#"{{"documents":1,"x":[{}1]}}"#, "1,".repeat(MAX_VALUES));
        assert_eq!(
            crate::json::parse_json::<EnvelopeDefinition>(body.as_bytes()).err(),
            Some(crate::error::ApiError::InvalidRequestBody {
                path: Some("documents".to_owned())
            })
        );
        let body = body.replace(r#""documents":1"#, r#""documents":[]"#);
        assert_eq!(
            crate::fields::check_fields(body.as_bytes()),
            Err(crate::error::ApiError::InvalidRequestBody { path: None })
        );
    }

    /// The body at the limit is accepted, and the one with one more is not.
    /// Reading ends at what is one too many.
    #[test]
    fn values_have_an_exact_limit() {
        // What comes before the first item with how much it counts, and an item
        // with how much it counts. What is left up to the limit are single values.
        for (before, counted, item, counts) in [
            // The body is a value and an object. A list is one more, and so is
            // the name before it.
            (r#"{"x":["#, 5, "1", 1),
            (r#"{"x":["#, 5, "{}", 2),
            (r#"{"x":["#, 5, "[]", 2),
            (r#"{"x":["#, 5, "[ \n]", 2),
            (r#"{"x":["#, 5, "[1]", 3),
            (r#"{"x":["#, 5, "[[]]", 4),
            (r#"{"x":["#, 5, r#"{"a":[]}"#, 5),
        ] {
            let room = MAX_VALUES - counted;
            let items = vec![item; room / counts].into_iter();
            let mut items: Vec<_> = items.chain(vec!["1"; room % counts]).collect();
            let body = |items: &[&str]| format!("{before}{}]}}", items.join(","));
            assert!(read(&body(&items)).is_some(), "{item}");
            items.push("1");
            let body = body(&items);
            assert_eq!(refused(&body), body.len() - "1]}".len(), "{item}");
        }
        // Names, each with its value: an even number, as the limit is.
        let names = |count: usize| {
            let names: Vec<_> = (0..count).map(|i| format!(r#""{i}":1"#)).collect();
            format!("{{{}}}", names.join(","))
        };
        let most = (MAX_VALUES - 2) / 2;
        assert!(read(&names(most)).is_some());
        let body = names(most + 1);
        assert_eq!(refused(&body), body.len() - ":1}".len());
        // An empty list as the last value, with nothing left for an item.
        let last = |list: &str| {
            let body = names(most - 1);
            format!(r#"{},"x":{list}}}"#, &body[..body.len() - 1])
        };
        assert!(read(&last("1")).is_some());
        assert!(read(&last("[]")).is_none());
        let last = |list: &str| last(list).replacen(r#""0":1,"#, "", 1);
        assert!(read(&last("[]")).is_some());
        assert!(read(&last("[1]")).is_some());
        assert!(read(&last("[1,1]")).is_none());
    }

    /// An envelope with as much as DocuSign's limits let it have (100
    /// recipients, 3000 anchor tabs, 500 custom fields) and as many documents as
    /// signxline takes, each with every plain field of the contract, needs under
    /// a quarter of the limit. If its tabs also have all metadata that an answer
    /// can hold, as when a caller sends back what it got, it still passes.
    #[test]
    fn the_largest_envelope_to_expect_passes() {
        fn object(of: ContractType, metadata: bool, more: &str) -> String {
            let mut fields = Vec::new();
            for (name, shape) in of.fields() {
                match shape {
                    Shape::Value => fields.push(format!(r#""{name}":"1""#)),
                    Shape::Object(ContractType::PropertyMetadata) if metadata => {
                        let value = object(ContractType::PropertyMetadata, false, "");
                        fields.push(format!(r#""{name}":{value}"#));
                    }
                    _ => {}
                }
            }
            format!("{{{}{more}}}", fields.join(","))
        }
        let list = |item: String, count: usize| format!("[{}]", vec![item; count].join(","));
        for (metadata, part) in [(false, 4), (true, 1)] {
            let tabs = list(object(ContractType::Text, metadata, ""), 30);
            let tabs = format!(r#","tabs":{{"textTabs":{tabs}}}"#);
            let signers = list(object(ContractType::Signer, false, &tabs), 100);
            let documents = list(object(ContractType::Document, false, ""), 1000);
            let fields = list(object(ContractType::TextCustomField, false, ""), 500);
            let more = format!(
                r#","documents":{documents},"recipients":{{"signers":{signers}}},"customFields":{{"textCustomFields":{fields}}}"#
            );
            let body = object(ContractType::EnvelopeDefinition, false, &more);
            // Lists of single values fill it up to the limit.
            let room = MAX_VALUES - MAX_VALUES / part;
            let body = format!(
                r#"{},"x":[{}1]}}"#,
                &body[..body.len() - 1],
                "1,".repeat(room)
            );
            assert!(read(&body).is_some(), "{metadata}");
        }
    }

    /// A name without a text, such as half of a surrogate pair, isn't compared
    /// with others, so it can stay repeated. No reader gets such an object: only
    /// one that nobody reads can have it.
    #[test]
    fn a_name_without_a_text_is_read_by_nobody() {
        fn is_read<T: RequestBody>(body: &[u8]) -> bool {
            crate::json::parse_json::<T>(body).is_ok()
        }
        for name in [&br"\ud800"[..], br"a\uDC00", b"\xff", b"Status\xff"] {
            let twice = [b"{\"", name, b"\": 1, \"", name, b"\": 2}"].concat();
            let within =
                |before: &str, after: &str| [before.as_bytes(), &twice, after.as_bytes()].concat();
            // Read by the parser, by the check of the refused fields, or both.
            for (before, after) in [
                ("", ""),
                (r#"{"documents": ["#, "]}"),
                (r#"{"recipients": "#, "}"),
                (r#"{"recipients": {"signers": ["#, "]}}"),
                (
                    r#"{"recipients": {"signers": [{"recipientSignatureProviders": ["#,
                    "]}]}}",
                ),
                (r#"{"workflow": "#, "}"),
                (r#"{"customFields": "#, "}"),
                (r#"{"customFields": {"textCustomFields": ["#, "]}}"),
                (r#"{"eventNotification": "#, "}"),
                (r#"{"eventNotification": {"eventData": "#, "}}"),
            ] {
                let body = within(before, after);
                assert!(
                    crate::fields::check_fields(&body).is_err()
                        || !is_read::<EnvelopeDefinition>(&body),
                    "{}",
                    String::from_utf8_lossy(&body)
                );
            }
            for body in [&twice[..], &within(r#"{"signers": ["#, "]}")] {
                assert!(!is_read::<RecipientsInput>(body));
                assert!(!is_read::<RecipientsInput<RecipientRef>>(body));
            }
            assert!(!is_read::<ConfigInput>(&twice));
            assert!(!is_read::<ConfigInput>(&within(r#"{"eventData": "#, "}")));
            assert!(!is_read::<DisclosureInput>(&twice));
            assert!(!is_read::<CustomFieldsInput>(&twice));
            assert!(!is_read::<DocumentsDefinition>(&twice));
            assert!(!is_read::<DocumentRefs>(&twice));
            assert!(!is_read::<EnvelopeUpdate>(&twice));
            assert!(!is_read::<EnvelopeIdsRequest>(&twice));
            assert!(!is_read::<FoldersRequest>(&twice));
            for (before, after) in [("", ""), (r#"{"textTabs": ["#, "]}")] {
                assert!(!is_read::<TabsBody>(&within(before, after)));
                let before = format!(r#"{{"signers": [{{"tabs": {before}"#);
                let body = within(&before, &format!("{after}}}]}}"));
                assert!(!is_read::<RecipientsInput>(&body));
            }
            // Nobody reads these: of the second, only that it is there.
            for before in [r#"{"madeUp": "#, r#"{"emailSettings": "#] {
                let body = within(before, "}");
                assert!(crate::fields::check_fields(&body).is_ok());
                assert!(is_read::<EnvelopeDefinition>(&body));
            }
        }
    }

    /// Between two values, names that the contract doesn't know are compared as
    /// they are spelled, also in an object of the contract.
    #[test]
    fn unknown_names_differ_by_case_between_values() {
        assert!(read(r#"{"documents": [{"MADEUP": 1, "madeUp": 1}]}"#).is_some());
        let twice =
            |a, b| format!(r#"{{"documents": [{{"{a}": 1}}], "Documents": [{{"{b}": 1}}]}}"#);
        assert!(read(&twice("madeUp", "madeUp")).is_some());
        assert!(read(&twice("madeUp", "MADEUP")).is_none());
        assert!(read(&twice("name", "NAME")).is_some());
    }
}
