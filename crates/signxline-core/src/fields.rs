//! The fields a recipient fills in: what a value may be, what is still
//! missing, and the hashes of what was shown and signed (Plan 1.5 spec §6.4,
//! §6.6).
//!
//! No `Debug` output or error holds a value.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Date, Month};
use uuid::Uuid;

use crate::email::email_is_valid;
use crate::tabs::MAX_VALUE_BYTES;
use crate::tabs::numerical::{MAX_AMOUNT, MIN_AMOUNT, Numerical, parse_amount};

/// What a field asks for: the type of its tab.
pub use crate::tabs::TabType as FieldKind;

/// Whether the server sets the value, whatever the signer sends.
fn is_server_set(kind: FieldKind) -> bool {
    matches!(
        kind,
        FieldKind::DateSigned
            | FieldKind::FullName
            | FieldKind::FirstName
            | FieldKind::LastName
            | FieldKind::EmailAddress
            | FieldKind::Note
    )
}

/// A field of a recipient.
#[derive(Clone, PartialEq, Eq)]
pub struct Field {
    pub id: Uuid,
    pub kind: FieldKind,
    pub required: bool,
    pub locked: bool,
    /// In characters.
    pub max_length: Option<u32>,
    /// The values a radio group or a list offers.
    pub options: Vec<String>,
    /// The sender's value, or the server's own.
    pub initial: Option<Value>,
    /// The bounds and formats of a `numerical` tab. Its own `value` counts for
    /// nothing here: the sender's is in `initial`.
    pub numerical: Option<Numerical>,
}

impl fmt::Debug for Field {
    /// Prints the number of options, never the options: one may be the value.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Field")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("required", &self.required)
            .field("locked", &self.locked)
            .field("max_length", &self.max_length)
            .field("options_len", &self.options.len())
            .field("initial", &self.initial)
            .field("numerical", &self.numerical)
            .finish()
    }
}

impl Field {
    fn is_read_only(&self) -> bool {
        self.locked || is_server_set(self.kind)
    }
}

/// The value of a field. JSON: a string, a boolean, or `{"adopted": "<id>"}`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    /// JSON null, distinct from choosing an option whose value is "".
    Clear,
    Text(String),
    Checked(bool),
    /// The ID of an adopted signature or adopted initials.
    #[serde(with = "adopted")]
    Adopted(Uuid),
}

impl fmt::Debug for Value {
    /// Prints the type, never the value.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Clear => "Clear",
            Self::Text(_) => "Text(***)",
            Self::Checked(_) => "Checked(***)",
            Self::Adopted(_) => "Adopted(***)",
        })
    }
}

mod adopted {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use uuid::Uuid;

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Object {
        adopted: Uuid,
    }

    pub fn serialize<S: Serializer>(id: &Uuid, serializer: S) -> Result<S::Ok, S::Error> {
        Object { adopted: *id }.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
        Object::deserialize(deserializer).map(|object| object.adopted)
    }
}

/// Where a field stands; a radio group has one place per option.
#[derive(Clone, PartialEq)]
pub struct Place {
    pub document: u32,
    pub page: u32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub option: Option<String>,
}

impl fmt::Debug for Place {
    /// Prints whether there is an option, never the option.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Place")
            .field("document", &self.document)
            .field("page", &self.page)
            .field("x", &self.x)
            .field("y", &self.y)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("has_option", &self.option.is_some())
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub struct PlacedField {
    pub label: String,
    pub option_texts: Vec<String>,
    pub field: Field,
    pub places: Vec<Place>,
}

/// What the signer sees: a locked field's or the server's own value, else the
/// saved one (also a saved "cleared"), else `initial`.
pub fn effective(field: &Field, saved: Option<&Option<Value>>) -> Option<Value> {
    match saved {
        Some(saved) if !field.is_read_only() => saved.clone(),
        _ => field.initial.clone(),
    }
}

/// Why a value was refused.
#[derive(thiserror::Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueError {
    #[error("the field cannot be changed")]
    Locked,
    #[error("the value has the wrong type for the field")]
    WrongType,
    #[error("the value is too long")]
    TooLong,
    #[error("the value is not a number")]
    NotANumber,
    #[error("the amount is not within the field's bounds")]
    OutOfBounds,
    #[error("the value is not a date (MM/dd/yyyy)")]
    NotADate,
    #[error("the value is not an email address")]
    NotAnEmail,
    #[error("the value is not one of the options")]
    NotAnOption,
}

/// Whether the field may have this value. A read-only field takes only the
/// value it has. An empty text passes for a field that is typed in: whether
/// it may stay empty is for [`missing`] to say. That an adoption exists and
/// is the recipient's own is for the caller to check.
pub fn check(field: &Field, value: &Value) -> Result<(), ValueError> {
    if matches!(value,Value::Text(s) if s.contains(char::from(0))) {
        return Err(ValueError::WrongType);
    }
    if field.is_read_only() {
        return if field.initial.as_ref() == Some(value) {
            Ok(())
        } else {
            Err(ValueError::Locked)
        };
    }
    match (field.kind, value) {
        (_, Value::Clear) => Ok(()),
        (FieldKind::SignHere | FieldKind::InitialHere, Value::Adopted(_))
        | (FieldKind::Checkbox, Value::Checked(_)) => Ok(()),
        (FieldKind::SignHere | FieldKind::InitialHere | FieldKind::Checkbox, _) => {
            Err(ValueError::WrongType)
        }
        (_, Value::Text(text)) => check_text(field, text),
        _ => Err(ValueError::WrongType),
    }
}

fn check_text(field: &Field, text: &str) -> Result<(), ValueError> {
    if matches!(field.kind, FieldKind::RadioGroup | FieldKind::List) {
        return if field.options.iter().any(|option| option == text) {
            Ok(())
        } else {
            Err(ValueError::NotAnOption)
        };
    }
    let max = field.max_length.and_then(|max| usize::try_from(max).ok());
    if text.len() > MAX_VALUE_BYTES || max.is_some_and(|max| text.chars().count() > max) {
        return Err(ValueError::TooLong);
    }
    if text.is_empty() {
        return Ok(());
    }
    if field.kind == FieldKind::Numerical {
        return check_amount(field, text);
    }
    let (valid, error) = match field.kind {
        FieldKind::Number => (is_decimal(text), ValueError::NotANumber),
        FieldKind::Date => (is_date(text), ValueError::NotADate),
        FieldKind::Email => (email_is_valid(text), ValueError::NotAnEmail),
        _ => return Ok(()),
    };
    if valid { Ok(()) } else { Err(error) }
}

/// Digits, with an optional `-` before them and an optional `.` between them.
fn is_decimal(text: &str) -> bool {
    let number = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    [whole, fraction]
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// An amount as a sender's `numericalValue` is one, within the same bounds.
/// It is typed the same way under every `localePolicy`, which only says how it
/// is shown (Plan 1.4b spec §5.5).
fn check_amount(field: &Field, text: &str) -> Result<(), ValueError> {
    let amount = parse_amount(text).map_err(|_| ValueError::NotANumber)?;
    let (min, max) = match &field.numerical {
        Some(n) => (n.min, n.max),
        None => (MIN_AMOUNT, MAX_AMOUNT),
    };
    if (min..=max).contains(&amount) {
        Ok(())
    } else {
        Err(ValueError::OutOfBounds)
    }
}

/// A day of the calendar as `MM/dd/yyyy`, from the year 1 on.
pub fn is_date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('/').collect();
    let &[month, day, year] = parts.as_slice() else {
        return false;
    };
    let digits = |s: &str, len| s.len() == len && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(month, 2) || !digits(day, 2) || !digits(year, 4) {
        return false;
    }
    let (Ok(month), Ok(day), Ok(year)) = (month.parse::<u8>(), day.parse(), year.parse()) else {
        return false;
    };
    year > 0
        && Month::try_from(month)
            .is_ok_and(|month| Date::from_calendar_date(year, month, day).is_ok())
}

/// IDs of the required fields without a value, in the order given. `values`
/// are the [`effective`] ones, not only those saved: a sender's value that the
/// signer left alone fills its field. A field the signer can't fill is never
/// missing; an unchecked checkbox and a blank text are no value.
pub fn missing(fields: &[Field], values: &BTreeMap<Uuid, Value>) -> Vec<Uuid> {
    let filled = |field: &Field| match values.get(&field.id) {
        Some(Value::Text(text))
            if matches!(field.kind, FieldKind::RadioGroup | FieldKind::List) =>
        {
            field.options.contains(text)
        }
        Some(Value::Clear) => false,
        Some(Value::Text(text)) => !text.trim().is_empty(),
        Some(Value::Checked(checked)) => *checked,
        Some(Value::Adopted(_)) => true,
        None => false,
    };
    fields
        .iter()
        .filter(|field| field.required && !field.is_read_only() && !filled(field))
        .map(|field| field.id)
        .collect()
}

/// Over the documents' (ID, SHA-256) and the recipient's fields with their
/// places. The order of the documents and of a field's places counts, the
/// order of the fields doesn't.
pub fn content_revision(documents: &[(u32, [u8; 32])], placed: &[PlacedField]) -> [u8; 32] {
    let mut hash = Encoder::new("signxline content revision 1");
    hash.count(documents.len());
    for (id, sha256) in documents {
        hash.number((*id).into());
        hash.bytes(sha256);
    }
    let mut placed: Vec<&PlacedField> = placed.iter().collect();
    placed.sort_by_key(|p| p.field.id);
    hash.count(placed.len());
    for PlacedField {
        field,
        places,
        label,
        option_texts,
    } in placed
    {
        hash.field(field);
        hash.bytes(label.as_bytes());
        hash.count(option_texts.len());
        for text in option_texts {
            hash.bytes(text.as_bytes());
        }
        hash.count(places.len());
        for place in places {
            hash.place(place);
        }
    }
    hash.finish()
}

/// Over the revision, the values by field ID, and the SHA-256 of each adopted
/// image.
pub fn signed_hash(
    revision: &[u8; 32],
    values: &BTreeMap<Uuid, Value>,
    images: &BTreeMap<Uuid, [u8; 32]>,
) -> [u8; 32] {
    let mut hash = Encoder::new("signxline signed values 1");
    hash.bytes(revision);
    hash.count(values.len());
    for (field, value) in values {
        hash.bytes(field.as_bytes());
        hash.value(value);
    }
    hash.count(images.len());
    for (adoption, sha256) in images {
        hash.bytes(adoption.as_bytes());
        hash.bytes(sha256);
    }
    hash.finish()
}

/// Hashes what it is given in an encoding of its own, so that no two contents
/// read the same: a number is 8 bytes, big-endian; bytes and texts follow
/// their length; a list follows its count; an option is 0, or 1 and what it
/// holds. The first text says what the hash is over. The signed hash is kept
/// for good, so a change of this encoding needs another first text; the test
/// `hashes_pinned` makes it visible.
struct Encoder(Sha256);

impl Encoder {
    fn new(over: &str) -> Self {
        let mut hash = Self(Sha256::new());
        hash.bytes(over.as_bytes());
        hash
    }

    fn number(&mut self, n: u64) {
        self.0.update(n.to_be_bytes());
    }

    fn count(&mut self, n: usize) {
        // `usize` has at most 64 bits.
        self.number(n as u64);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.count(bytes.len());
        self.0.update(bytes);
    }

    fn option<T>(&mut self, option: Option<T>, encode: impl FnOnce(&mut Self, T)) {
        self.number(option.is_some().into());
        if let Some(inner) = option {
            encode(self, inner);
        }
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Clear => self.number(3),
            Value::Text(text) => {
                self.number(0);
                self.bytes(text.as_bytes());
            }
            Value::Checked(checked) => {
                self.number(1);
                self.number((*checked).into());
            }
            Value::Adopted(id) => {
                self.number(2);
                self.bytes(id.as_bytes());
            }
        }
    }

    fn field(&mut self, field: &Field) {
        // Taken apart, so that a new part can't be left out unseen.
        let Field {
            id,
            kind,
            required,
            locked,
            max_length,
            options,
            initial,
            numerical,
        } = field;
        self.bytes(id.as_bytes());
        self.bytes(kind.type_name().as_bytes());
        self.number((*required).into());
        self.number((*locked).into());
        self.option(*max_length, |hash, max| hash.number(max.into()));
        self.count(options.len());
        for option in options {
            self.bytes(option.as_bytes());
        }
        self.option(initial.as_ref(), Self::value);
        // Only this kind has it, and the kind is in the hash already.
        if *kind == FieldKind::Numerical {
            self.option(numerical.as_ref(), Self::numerical);
        }
    }

    fn numerical(&mut self, numerical: &Numerical) {
        let Numerical {
            // In `initial`.
            value: _,
            min,
            max,
            validation_type,
            // What it asks for is in the fields below, but for one flag.
            policy,
            currency_code,
            positive_format,
            negative_format,
        } = numerical;
        for amount in [min, max] {
            self.bytes(&amount.0.to_be_bytes());
        }
        self.bytes(validation_type.as_str().as_bytes());
        self.number(policy.long_currency.into());
        for name in [currency_code, positive_format, negative_format] {
            self.bytes(name.as_bytes());
        }
    }

    fn place(&mut self, place: &Place) {
        let Place {
            document,
            page,
            x,
            y,
            width,
            height,
            option,
        } = place;
        self.number((*document).into());
        self.number((*page).into());
        for length in [x, y, width, height] {
            self.number(length.to_bits());
        }
        self.option(option.as_ref(), |hash, option| {
            hash.bytes(option.as_bytes());
        });
    }

    fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

impl fmt::Debug for PlacedField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlacedField")
            .field("field", &self.field)
            .field("places", &self.places)
            .finish_non_exhaustive()
    }
}
