//! `documents[].htmlDefinition` on a document (Plan 2.4 spec §3, D-0242).
//!
//! [`check`] reads the object of one listed document into an [`Intake`]:
//!
//! - `source: "document"` (any case), or no `source` at all, keeps today's
//!   behaviour when the document has bytes: the whole object is ignored and
//!   logged and the signer sees pages. Without bytes it is `400` naming `source`; whether
//!   bytes came is known only once a multipart body is read, so
//!   [`Intake::resolve`] decides.
//! - Any other `source` is HTML code: the document's source. It has no bytes
//!   of its own; `documentBase64`, `fileExtension` or a part of a multipart
//!   body beside it is `400` naming both.
//! - `maxScreenWidth` is a whole number 1 to 10000, `showMobileOptimizedToggle`
//!   a boolean, `headerLabel` plain text of 1 to 200 characters,
//!   `removeEmptyTags` comma-separated tag names (the reader checks the
//!   names), `documentId` the document's own ID. Blank text in the optional
//!   fields asks for nothing.
//! - `displayAnchors` and `displayAnchorPrefix` (smart sections) are
//!   `NOT_IMPLEMENTED_IN_THIS_RELEASE` for an HTML source when they ask for
//!   something, naming the field alone (that error carries no path);
//!   `displayOrder`, `displayPageNumber` and `documentGuid` are ignored and
//!   logged.
//!
//! Every other refusal names the field's path in the request, never its
//! value.

use std::collections::BTreeSet;
use std::fmt;

use serde::Deserialize;
use serde_json::Value;

use signxline_core::envelope::caller_id;

use crate::error::ApiError;
use crate::model::opt_str_or_num;

/// The longest `headerLabel`, in characters.
pub const MAX_HEADER_LABEL: usize = 200;
/// The widest `maxScreenWidth`, in pixels.
pub const MAX_SCREEN_WIDTH: u16 = 10_000;

/// `documents[].htmlDefinition` as sent. `Debug` shows the length of
/// `source`, never its text.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlDefinitionInput {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub max_screen_width: Option<String>,
    #[serde(default, deserialize_with = "opt_blank_or_bool")]
    pub show_mobile_optimized_toggle: Option<bool>,
    #[serde(default)]
    pub header_label: Option<String>,
    #[serde(default)]
    pub remove_empty_tags: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub document_id: Option<String>,
    #[serde(default)]
    pub display_anchors: Option<Value>,
    #[serde(default)]
    pub display_anchor_prefix: Option<Value>,
    #[serde(default)]
    pub display_order: Option<Value>,
    #[serde(default)]
    pub display_page_number: Option<Value>,
    #[serde(default)]
    pub document_guid: Option<Value>,
}

impl fmt::Debug for HtmlDefinitionInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HtmlDefinitionInput")
            .field("source_len", &self.source.as_ref().map(String::len))
            .field("max_screen_width", &self.max_screen_width)
            .field(
                "show_mobile_optimized_toggle",
                &self.show_mobile_optimized_toggle,
            )
            .finish_non_exhaustive()
    }
}

/// `documents[].htmlDefinition` of a document, kept as sent until its
/// `source` is known: beside bytes, `source: "document"` or no `source`
/// ignores the whole object, a wrong type in its other fields included
/// (spec §3, D-0242). `Debug` names the fields, never their values.
#[derive(Default, Deserialize)]
#[serde(transparent)]
pub struct DocumentDefinition(serde_json::Map<String, Value>);

impl fmt::Debug for DocumentDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentDefinition")
            .field("fields", &self.0.len())
            .finish_non_exhaustive()
    }
}

impl DocumentDefinition {
    /// Whether it asks for pages, as before Plan 2.4: no `source`, a blank
    /// one, or `"document"` in any case.
    fn asks_for_pages(&self) -> bool {
        match self.0.get("source") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => {
                s.trim().is_empty() || s.trim().eq_ignore_ascii_case("document")
            }
            Some(_) => false,
        }
    }

    /// The fields with their types, for an HTML source. A wrong type names
    /// the field's path, as for the rest of the body.
    fn typed(self, index: usize) -> Result<HtmlDefinitionInput, ApiError> {
        serde_path_to_error::deserialize(Value::Object(self.0)).map_err(|err| {
            let inner = err.path().to_string();
            let named = err.inner().classify() == serde_json::error::Category::Data
                && inner != "."
                && inner != "?";
            ApiError::InvalidRequestBody {
                path: Some(if named {
                    path(index, &inner)
                } else {
                    format!("documents[{index}].htmlDefinition")
                }),
            }
        })
    }
}

/// `showMobileOptimizedToggle`: a boolean, or `"true"` / `"false"` in any
/// case; absent, `null` or blank text asks for nothing, like the other
/// optional fields of the definition. Anything else is refused without
/// repeating the value.
fn opt_blank_or_bool<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(b)),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => Ok(Some(true)),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => Ok(Some(false)),
        // A fixed text: the value is not repeated.
        Some(_) => Err(serde::de::Error::custom("expected \"true\" or \"false\"")),
    }
}

/// An HTML source with its settings, checked. `Debug` shows the length of
/// the source and of the label, never their text.
#[derive(Clone, PartialEq, Eq)]
pub struct HtmlSpec {
    pub source: String,
    pub max_screen_width: Option<u16>,
    /// `None` is true.
    pub toggle: Option<bool>,
    pub header_label: Option<String>,
    /// Lower case, without repeats, sorted.
    pub remove_empty_tags: Vec<String>,
}

impl HtmlSpec {
    /// `removeEmptyTags` as stored: the names joined by commas, `None` when
    /// there are none.
    pub fn stored_tags(&self) -> Option<String> {
        (!self.remove_empty_tags.is_empty()).then(|| self.remove_empty_tags.join(","))
    }
}

impl fmt::Debug for HtmlSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HtmlSpec")
            .field("source_len", &self.source.len())
            .field("max_screen_width", &self.max_screen_width)
            .field("toggle", &self.toggle)
            .field(
                "header_label_len",
                &self.header_label.as_ref().map(|l| l.chars().count()),
            )
            .field("remove_empty_tags", &self.remove_empty_tags)
            .finish()
    }
}

/// What a document's `htmlDefinition` asks for, before its bytes are known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intake {
    /// `source: "document"`: ignored when the document has bytes.
    FromDocument,
    /// An HTML source: the document has no bytes of its own.
    Source(HtmlSpec),
}

impl Intake {
    /// The HTML source of the `index`th document, once it is known whether
    /// the request gave the document bytes (inline or as a part).
    pub fn resolve(self, index: usize, has_bytes: bool) -> Result<Option<HtmlSpec>, ApiError> {
        match (self, has_bytes) {
            (Intake::FromDocument, true) => {
                tracing::info!(
                    field = "htmlDefinition",
                    "ignored a document's htmlDefinition with source \"document\""
                );
                Ok(None)
            }
            (Intake::FromDocument, false) => Err(at(index, "source")),
            (Intake::Source(_), true) => Err(with_bytes(index)),
            (Intake::Source(spec), false) => Ok(Some(spec)),
        }
    }
}

fn path(index: usize, field: &str) -> String {
    format!("documents[{index}].htmlDefinition.{field}")
}

fn at(index: usize, field: &str) -> ApiError {
    ApiError::InvalidParameterAt {
        path: path(index, field),
    }
}

/// HTML code together with bytes of the document: names both.
pub fn with_bytes(index: usize) -> ApiError {
    beside(index, "documentBase64")
}

/// HTML code together with `field` of the document, which gives or names
/// bytes of its own: names both.
pub fn beside(index: usize, field: &str) -> ApiError {
    ApiError::InvalidParameterAt {
        path: format!("{}, documents[{index}].{field}", path(index, "source")),
    }
}

/// Whether a field the server does not build asks for something: `null`,
/// `false`, an empty list or object and blank text ask for nothing.
fn asks(value: &Option<Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("false"),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(_) => true,
    }
}

/// Text that holds what reads as an HTML tag: `<` before a letter, `/`, `!`
/// or `?`.
fn has_tag(text: &str) -> bool {
    text.as_bytes()
        .windows(2)
        .any(|w| w[0] == b'<' && (w[1].is_ascii_alphabetic() || matches!(w[1], b'/' | b'!' | b'?')))
}

/// Reads the `htmlDefinition` of the `index`th document, whose ID is
/// `document_id` (see the module documentation).
pub fn check(
    index: usize,
    document_id: u32,
    definition: DocumentDefinition,
) -> Result<Intake, ApiError> {
    // No source asks for nothing more than `source: "document"`: ignored
    // beside bytes, as before Plan 2.4, its other fields unread; without
    // bytes `400` naming `source`.
    if definition.asks_for_pages() {
        return Ok(Intake::FromDocument);
    }
    let mut input = definition.typed(index)?;
    let Some(source) = input.source.take() else {
        return Ok(Intake::FromDocument);
    };
    if !has_tag(&source) {
        return Err(at(index, "source"));
    }
    // Blank text asks for nothing, as for the other settings (D-0242).
    if let Some(raw) = input
        .document_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && caller_id(raw).ok() != Some(document_id)
    {
        return Err(at(index, "documentId"));
    }
    let toggle = input.show_mobile_optimized_toggle;
    let shared = shared(&input, &|field| at(index, field))?;
    Ok(Intake::Source(HtmlSpec {
        source,
        max_screen_width: shared.max_screen_width,
        toggle,
        header_label: shared.header_label,
        remove_empty_tags: shared.remove_empty_tags.unwrap_or_default(),
    }))
}

/// The fields a document's definition and a preview's body read alike.
struct Shared {
    max_screen_width: Option<u16>,
    header_label: Option<String>,
    /// `None` when absent or blank.
    remove_empty_tags: Option<Vec<String>>,
}

/// Reads the fields of [`Shared`], refusing by `at(field)`, in the order the
/// module documentation gives.
fn shared(input: &HtmlDefinitionInput, at: &dyn Fn(&str) -> ApiError) -> Result<Shared, ApiError> {
    if asks(&input.display_anchors) {
        return Err(ApiError::NotImplementedInThisRelease {
            field: "displayAnchors",
        });
    }
    if asks(&input.display_anchor_prefix) {
        return Err(ApiError::NotImplementedInThisRelease {
            field: "displayAnchorPrefix",
        });
    }
    for (field, value) in [
        ("displayOrder", &input.display_order),
        ("displayPageNumber", &input.display_page_number),
        ("documentGuid", &input.document_guid),
    ] {
        if !matches!(value, None | Some(Value::Null)) {
            tracing::info!(field, "ignored a field of htmlDefinition");
        }
    }
    let max_screen_width = match input.max_screen_width.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(raw) => Some(
            raw.parse::<u16>()
                .ok()
                .filter(|w| (1..=MAX_SCREEN_WIDTH).contains(w))
                .ok_or_else(|| at("maxScreenWidth"))?,
        ),
    };
    let header_label = match input.header_label.clone() {
        None => None,
        Some(label) if label.trim().is_empty() => None,
        Some(label) => {
            if label.chars().count() > MAX_HEADER_LABEL || has_tag(&label) {
                return Err(at("headerLabel"));
            }
            Some(label)
        }
    };
    let remove_empty_tags: BTreeSet<String> = input
        .remove_empty_tags
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    Ok(Shared {
        max_screen_width,
        header_label,
        remove_empty_tags: (!remove_empty_tags.is_empty())
            .then(|| remove_empty_tags.into_iter().collect()),
    })
}

/// What a preview's body asks to change for this answer (spec §5): `None`
/// keeps the stored setting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewOverrides {
    pub max_screen_width: Option<u16>,
    pub toggle: Option<bool>,
    pub header_label: Option<String>,
    /// Lower case, without repeats, sorted.
    pub remove_empty_tags: Option<Vec<String>>,
}

/// Reads the body of a preview. `source` asks to change a document's
/// source: `400` naming it. `documentId`, when `document_id` is the one
/// previewed, must name it; the preview of every document ignores and logs
/// it. The other fields are read as on a document's definition, named
/// without a document's path.
pub fn check_preview(
    input: HtmlDefinitionInput,
    document_id: Option<u32>,
) -> Result<PreviewOverrides, ApiError> {
    let at = |field: &str| ApiError::InvalidParameterAt {
        path: field.to_owned(),
    };
    if input
        .source
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return Err(at("source"));
    }
    if let Some(raw) = input
        .document_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        match document_id {
            Some(id) if caller_id(raw.trim()).ok() != Some(id) => return Err(at("documentId")),
            Some(_) => {}
            None => tracing::info!(field = "documentId", "ignored a field of a preview"),
        }
    }
    let shared = shared(&input, &at)?;
    if let Some(tags) = &shared.remove_empty_tags
        && tags
            .iter()
            .any(|t| !signxline_templates::REMOVABLE.contains(&t.as_str()))
    {
        return Err(at("removeEmptyTags"));
    }
    Ok(PreviewOverrides {
        max_screen_width: shared.max_screen_width,
        toggle: input.show_mobile_optimized_toggle,
        header_label: shared.header_label,
        remove_empty_tags: shared.remove_empty_tags,
    })
}

impl crate::names::RequestBody for HtmlDefinitionInput {
    const CONTRACT: crate::names::ContractType = crate::names::ContractType::DocumentHtmlDefinition;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(value: Value) -> Result<Intake, ApiError> {
        check(2, 7, serde_json::from_value(value).unwrap())
    }

    fn spec(value: Value) -> HtmlSpec {
        match read(value) {
            Ok(Intake::Source(spec)) => spec,
            other => panic!("{other:?}"),
        }
    }

    fn refused(field: &str) -> ApiError {
        at(2, field)
    }

    const P: &str = "<p>Hello</p>";

    #[test]
    fn a_source_with_its_settings() {
        let got = spec(json!({
            "source": P,
            "maxScreenWidth": "640",
            "showMobileOptimizedToggle": "false",
            "headerLabel": "Terms",
            "removeEmptyTags": " P, h1,,p ,TD",
            "documentId": 7,
        }));
        assert_eq!(
            got,
            HtmlSpec {
                source: P.into(),
                max_screen_width: Some(640),
                toggle: Some(false),
                header_label: Some("Terms".into()),
                remove_empty_tags: vec!["h1".into(), "p".into(), "td".into()],
            }
        );
        assert_eq!(got.stored_tags().as_deref(), Some("h1,p,td"));
        let bare = spec(
            json!({"source": P, "maxScreenWidth": 10000, "headerLabel": " ", "documentId": " "}),
        );
        assert_eq!(bare.max_screen_width, Some(10000));
        assert_eq!(bare.header_label, None);
        assert_eq!(bare.toggle, None);
        assert_eq!(bare.stored_tags(), None);
        for (raw, want) in [
            (json!(""), None),
            (json!("  "), None),
            (Value::Null, None),
            (json!("TRUE"), Some(true)),
            (json!(false), Some(false)),
        ] {
            let got = spec(json!({"source": P, "showMobileOptimizedToggle": raw}));
            assert_eq!(got.toggle, want, "{raw}");
        }
        for raw in [json!("yes"), json!(1), json!([])] {
            let body = json!({"source": P, "showMobileOptimizedToggle": raw});
            assert!(
                serde_json::from_value::<HtmlDefinitionInput>(body).is_err(),
                "{raw}"
            );
        }
    }

    #[test]
    fn source_document_waits_for_the_bytes() {
        for source in ["document", "Document", " DOCUMENT "] {
            let intake =
                read(json!({"source": source, "displayAnchors": [{"startAnchor": "x"}]})).unwrap();
            assert_eq!(intake, Intake::FromDocument);
            assert_eq!(intake.clone().resolve(2, true), Ok(None));
            assert_eq!(intake.resolve(2, false), Err(refused("source")));
        }
        let html = read(json!({"source": P})).unwrap();
        assert_eq!(html.clone().resolve(2, true), Err(with_bytes(2)));
        assert!(matches!(html.resolve(2, false), Ok(Some(_))));
    }

    #[test]
    fn each_field_is_refused_by_name() {
        for body in [json!({}), json!({"source": null}), json!({"source": "  "})] {
            let intake = read(body.clone()).unwrap();
            assert_eq!(intake, Intake::FromDocument, "{body}");
            assert_eq!(intake.clone().resolve(2, true), Ok(None), "{body}");
            assert_eq!(intake.resolve(2, false), Err(refused("source")), "{body}");
        }
        for (body, field) in [
            (json!({"source": "just text, no element"}), "source"),
            (json!({"source": "a < b"}), "source"),
            (json!({"source": P, "documentId": "8"}), "documentId"),
            (json!({"source": P, "documentId": "x"}), "documentId"),
            (
                json!({"source": P, "maxScreenWidth": "0"}),
                "maxScreenWidth",
            ),
            (
                json!({"source": P, "maxScreenWidth": 10001}),
                "maxScreenWidth",
            ),
            (
                json!({"source": P, "maxScreenWidth": "12.5"}),
                "maxScreenWidth",
            ),
            (
                json!({"source": P, "maxScreenWidth": "-3"}),
                "maxScreenWidth",
            ),
            (
                json!({"source": P, "headerLabel": "<b>x</b>"}),
                "headerLabel",
            ),
            (
                json!({"source": P, "headerLabel": "a".repeat(201)}),
                "headerLabel",
            ),
        ] {
            assert_eq!(read(body.clone()), Err(refused(field)), "{body}");
        }
        // 200 characters, not bytes; a `<` that starts no tag is text.
        let label = "é".repeat(200);
        assert_eq!(
            spec(json!({"source": P, "headerLabel": label})).header_label,
            Some(label)
        );
        assert!(
            spec(json!({"source": P, "headerLabel": "a < b"}))
                .header_label
                .is_some()
        );
    }

    #[test]
    fn smart_sections_are_refused_when_they_ask() {
        for (body, field) in [
            (
                json!({"source": P, "displayAnchors": [{}]}),
                "displayAnchors",
            ),
            (
                json!({"source": P, "displayAnchorPrefix": "x"}),
                "displayAnchorPrefix",
            ),
        ] {
            assert_eq!(
                read(body),
                Err(ApiError::NotImplementedInThisRelease { field })
            );
        }
        for asks_nothing in [json!(null), json!([]), json!(""), json!({})] {
            spec(
                json!({"source": P, "displayAnchors": asks_nothing, "displayAnchorPrefix": asks_nothing}),
            );
        }
        // Ignored and logged.
        spec(
            json!({"source": P, "displayOrder": "2", "displayPageNumber": 3, "documentGuid": "g"}),
        );
    }

    #[test]
    fn debug_shows_no_text() {
        let secret = "<p>MARKER-html</p>";
        let input: HtmlDefinitionInput =
            serde_json::from_value(json!({"source": secret, "headerLabel": "MARKER-label"}))
                .unwrap();
        assert!(!format!("{input:?}").contains("MARKER"));
        let spec = spec(json!({"source": secret, "headerLabel": "MARKER-label"}));
        assert!(!format!("{spec:?}").contains("MARKER"));
    }
}
