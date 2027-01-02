//! An HTML source read into the resolved document (Plan 2.4 spec §4).
//!
//! The source is parsed by the WHATWG rules (`html5ever`), into a small
//! arena of our own, then walked tag by tag. Each tag of DocuSign's allowed
//! list keeps its text as a block, a mark or plain inline text, or is
//! refused by name; a tag outside the list is refused. Nothing the sender
//! wrote becomes markup or style: only text, marks, blocks and spots remain.
use crate::problem::{Code, Problems};
use crate::*;
use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, QualName, ns, parse_document};
use serde::{Deserialize, Serialize};
use signxline_core::tabs::{ListItemInput, TabInput};
use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// The limits of spec §4.2, the template format's numbers.
/// The largest source read, in bytes (spec §4.2).
pub const MAX_SOURCE: usize = 2 * 1024 * 1024;
const MAX_NODES: usize = 20_000;
const MAX_DEPTH: usize = 32;
const MAX_LISTS: usize = 6;
const MAX_SPOTS: usize = 1_000;
const MAX_TEXT: usize = 2 * 1024 * 1024;
const MAX_INLINES: usize = 100_000;

/// The block tags `removeEmptyTags` may name.
pub const REMOVABLE: [&str; 16] = [
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "table",
    "tr",
    "td",
    "th",
    "blockquote",
];

/// What the document itself says, beside its source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HtmlSettings {
    /// The document's name: the resolved document's title.
    pub title: String,
    /// Used when `<html lang>` is absent or not a language tag.
    pub language: String,
    pub page: Page,
    /// `removeEmptyTags`, split on commas and trimmed.
    pub remove_empty_tags: Vec<String>,
}

/// A recipient of the envelope, as the spots can name it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HtmlRecipient {
    pub id: String,
    pub role_name: Option<String>,
    /// Whether the recipient can have fields (a signer of any kind).
    pub signer: bool,
    /// The IDs `data-ds-recipient-id` names it by, when not `id`: a
    /// composite item's own IDs for its recipients.
    #[serde(default)]
    pub names: Option<Vec<String>>,
    /// The roles `data-ds-role` names it by, when not `role_name`: a
    /// composite item's own roles for its recipients.
    #[serde(default)]
    pub roles: Option<Vec<String>>,
}

impl HtmlRecipient {
    fn named(&self, id: &str) -> bool {
        match &self.names {
            Some(names) => names.iter().any(|n| n == id),
            None => self.id == id,
        }
    }

    fn has_role(&self, role: &str) -> bool {
        match &self.roles {
            Some(roles) => roles.iter().any(|r| r == role),
            None => self.role_name.as_deref() == Some(role),
        }
    }
}

/// A tab of the request on this document, placed by a `{{"tabLabel": …}}`
/// marker. The caller keeps the tab's own fields; positions don't apply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkerTab {
    pub kind: SpotKind,
    pub recipient_id: String,
    pub tab_label: String,
    /// The tab has an `anchorString`: named in the message when unplaced.
    pub anchor: bool,
    pub label: Option<String>,
    pub required: Option<bool>,
    pub width: Option<u16>,
    /// A `radioGroupTabs` item (kind `radio`, #116): its group's name and
    /// its radios' values, each placed by a `{{"groupName": …, "value": …}}`
    /// marker. Its `tab_label` is empty and no `tabLabel` marker names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
}

/// One tab of the document, at the spot whose ID is `spot`. It crosses
/// the render worker's pipe as [`TabWire`]: only the fields of `input`
/// the reader writes.
#[derive(Clone, Serialize, Deserialize)]
#[serde(into = "TabWire", from = "TabWire")]
pub struct HtmlTab {
    pub spot: String,
    pub kind: SpotKind,
    pub recipient_id: String,
    /// For a marker, the index of its tab in the `tabs` given; the tab's
    /// own fields apply. For an HTML tag, `None`, and `input` holds what the
    /// tag said (`tabLabel`, `tooltip`, `required`, `value`, `selected`,
    /// `locked`, `maxLength`) unchecked, for the tab rules to judge as they
    /// judge the same fields sent as JSON.
    pub marker: Option<usize>,
    pub input: TabInput,
}

impl std::fmt::Debug for HtmlTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HtmlTab")
            .field("spot", &self.spot)
            .field("kind", &self.kind)
            .field("recipient_id", &self.recipient_id)
            .field("marker", &self.marker)
            .finish_non_exhaustive()
    }
}

/// The fields of an [`HtmlTab`] on the wire.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TabWire {
    spot: String,
    kind: SpotKind,
    recipient_id: String,
    marker: Option<usize>,
    tab_label: Option<String>,
    tooltip: Option<String>,
    required: Option<String>,
    width: Option<String>,
    value: Option<String>,
    selected: Option<String>,
    locked: Option<String>,
    max_length: Option<String>,
    input_recipient_id: Option<String>,
    /// A list field's options (#116).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    list_items: Vec<ItemWire>,
    /// A radio's group (#116).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_name: Option<String>,
}

/// An item of a list field on the wire.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemWire {
    text: Option<String>,
    value: Option<String>,
    selected: Option<String>,
}

impl From<HtmlTab> for TabWire {
    fn from(tab: HtmlTab) -> TabWire {
        let input = tab.input;
        TabWire {
            spot: tab.spot,
            kind: tab.kind,
            recipient_id: tab.recipient_id,
            marker: tab.marker,
            tab_label: input.tab_label,
            tooltip: input.tooltip,
            required: input.required,
            width: input.width,
            value: input.value,
            selected: input.selected,
            locked: input.locked,
            max_length: input.max_length,
            input_recipient_id: input.recipient_id,
            group_name: input.group_name,
            list_items: input
                .list_items
                .into_iter()
                .map(|i| ItemWire {
                    text: i.text,
                    value: i.value,
                    selected: i.selected,
                })
                .collect(),
        }
    }
}

impl From<TabWire> for HtmlTab {
    fn from(w: TabWire) -> HtmlTab {
        HtmlTab {
            spot: w.spot,
            kind: w.kind,
            recipient_id: w.recipient_id,
            marker: w.marker,
            input: TabInput {
                tab_label: w.tab_label,
                tooltip: w.tooltip,
                required: w.required,
                width: w.width,
                value: w.value,
                selected: w.selected,
                locked: w.locked,
                max_length: w.max_length,
                recipient_id: w.input_recipient_id,
                group_name: w.group_name,
                list_items: w
                    .list_items
                    .into_iter()
                    .map(|i| ListItemInput {
                        text: i.text,
                        value: i.value,
                        selected: i.selected,
                    })
                    .collect(),
                ..Default::default()
            },
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HtmlDocument {
    pub filled: Filled,
    pub tabs: Vec<HtmlTab>,
    /// Tags and attributes passed over, for the log: `<style>`, `class`, …
    pub ignored: BTreeSet<String>,
}

/// The layout's limits on a field's ID and on a table (`page.rs`), checked
/// here so that the sender is told which tag or tab broke them.
const MAX_SPOT_ID: usize = 64;
const MAX_COLUMNS: usize = 12;

/// Whether `label` can be a field's label in the layout: at most 200
/// characters, without control or direction characters. A marker tab's
/// `tooltip` becomes its label.
pub fn spot_label_ok(label: &str) -> bool {
    label.chars().count() <= 200 && crate::parse::safe(label, false)
}

// ------------------------------------------------------------------ arena

enum Data {
    Document,
    Element {
        name: QualName,
        attrs: Vec<Attribute>,
    },
    Text(String),
    /// Comments, processing instructions, template contents.
    Other,
}

struct Node {
    parent: Option<usize>,
    children: Vec<usize>,
    /// How deep the node was when it was put in the tree. Only for stopping
    /// the parser early: nodes the parser moves later keep their first depth.
    depth: usize,
    data: Data,
}

struct Arena {
    nodes: RefCell<Vec<Node>>,
    deepest: std::cell::Cell<usize>,
}

impl Default for Arena {
    fn default() -> Self {
        let arena = Self {
            nodes: RefCell::default(),
            deepest: Default::default(),
        };
        arena.push(Data::Document);
        arena
    }
}

impl Arena {
    fn push(&self, data: Data) -> usize {
        let mut n = self.nodes.borrow_mut();
        n.push(Node {
            parent: None,
            children: Vec::new(),
            depth: 0,
            data,
        });
        n.len() - 1
    }

    fn detach(&self, node: usize) {
        let mut n = self.nodes.borrow_mut();
        if let Some(p) = n[node].parent.take() {
            n[p].children.retain(|c| *c != node);
        }
    }

    /// Insert at `index` of `parent`, merging text into a text neighbour.
    fn insert(&self, parent: usize, index: usize, child: NodeOrText<usize>) {
        match child {
            NodeOrText::AppendText(text) => {
                let mut n = self.nodes.borrow_mut();
                if index > 0 {
                    let before = n[parent].children[index - 1];
                    if let Data::Text(t) = &mut n[before].data {
                        t.push_str(&text);
                        return;
                    }
                }
                drop(n);
                let id = self.push(Data::Text(text.to_string()));
                let mut n = self.nodes.borrow_mut();
                n[id].parent = Some(parent);
                n[parent].children.insert(index, id);
            }
            NodeOrText::AppendNode(id) => {
                self.detach(id);
                let mut n = self.nodes.borrow_mut();
                n[id].parent = Some(parent);
                n[id].depth = n[parent].depth + 1;
                self.deepest.set(self.deepest.get().max(n[id].depth));
                let index = index.min(n[parent].children.len());
                n[parent].children.insert(index, id);
            }
        }
    }
}

impl TreeSink for Arena {
    type Handle = usize;
    type Output = Self;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Self {
        self
    }
    fn parse_error(&self, _msg: Cow<'static, str>) {}
    fn get_document(&self) -> usize {
        0
    }
    fn elem_name<'a>(&'a self, target: &'a usize) -> Ref<'a, QualName> {
        Ref::map(self.nodes.borrow(), |n| match &n[*target].data {
            Data::Element { name, .. } => name,
            _ => unreachable!("the tree builder asks only for elements' names"),
        })
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _: ElementFlags) -> usize {
        self.push(Data::Element { name, attrs })
    }
    fn create_comment(&self, _text: StrTendril) -> usize {
        self.push(Data::Other)
    }
    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> usize {
        self.push(Data::Other)
    }
    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        let end = self.nodes.borrow()[*parent].children.len();
        self.insert(*parent, end, child)
    }
    fn append_based_on_parent_node(
        &self,
        element: &usize,
        prev_element: &usize,
        child: NodeOrText<usize>,
    ) {
        let has_parent = self.nodes.borrow()[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child)
        } else {
            self.append(prev_element, child)
        }
    }
    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}
    fn get_template_contents(&self, _target: &usize) -> usize {
        // `<template>` is refused by name; its contents are never read.
        self.push(Data::Other)
    }
    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }
    fn set_quirks_mode(&self, _mode: QuirksMode) {}
    fn append_before_sibling(&self, sibling: &usize, new_node: NodeOrText<usize>) {
        if let NodeOrText::AppendNode(id) = &new_node {
            self.detach(*id);
        }
        let n = self.nodes.borrow();
        let Some(parent) = n[*sibling].parent else {
            return;
        };
        let index = n[parent]
            .children
            .iter()
            .position(|c| c == sibling)
            .unwrap_or(n[parent].children.len());
        drop(n);
        self.insert(parent, index, new_node)
    }
    fn add_attrs_if_missing(&self, target: &usize, attrs: Vec<Attribute>) {
        let mut n = self.nodes.borrow_mut();
        if let Data::Element { attrs: have, .. } = &mut n[*target].data {
            for a in attrs {
                if !have.iter().any(|h| h.name == a.name) {
                    have.push(a)
                }
            }
        }
    }
    fn remove_from_parent(&self, target: &usize) {
        self.detach(*target)
    }
    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        let mut n = self.nodes.borrow_mut();
        let children = std::mem::take(&mut n[*node].children);
        for c in &children {
            n[*c].parent = Some(*new_parent);
        }
        n[*new_parent].children.extend(children);
    }
}

// ------------------------------------------------------------ the tags

#[derive(Clone, Copy, PartialEq)]
enum Class {
    /// A block holding text: a paragraph of its own.
    Paragraph,
    Heading(u8),
    List(bool),
    Item,
    Table,
    /// `thead`, `tbody`, `tfoot`: their rows belong to the table.
    Section,
    Row,
    Cell(bool),
    Caption,
    Rule,
    /// `img`: a picture of its own, between blocks (#116).
    Picture,
    Break,
    Mark(Mark),
    /// Inline text kept, without a mark.
    Plain,
    /// Structure that carries no text of its own: its children are read.
    Through,
    /// Passed over with its content, and listed for the log.
    Ignored,
    /// Carries no text: skipped silently.
    Empty,
    Refused(&'static str),
}

/// Form controls: refused as text, accepted as fields.
const FORM_TAGS: &[&str] = &[
    "select", "textarea", "button", "input", "form", "fieldset", "legend", "datalist", "optgroup",
    "option", "output", "meter", "progress", "keygen",
];

fn class(tag: &str) -> Class {
    use Class::*;
    match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Heading((tag.as_bytes()[1] - b'0').min(3)),
        "p" | "div" | "blockquote" | "section" | "article" | "header" | "footer" | "main"
        | "nav" | "aside" | "figure" | "figcaption" | "address" | "center" | "pre" | "dl"
        | "dt" | "dd" => Paragraph,
        "ul" | "menu" | "dir" => List(false),
        "ol" => List(true),
        "li" => Item,
        "table" => Table,
        "thead" | "tbody" | "tfoot" => Section,
        "tr" => Row,
        "th" => Cell(true),
        "td" => Cell(false),
        "caption" => Caption,
        "hr" => Rule,
        "br" => Break,
        "b" | "strong" => Mark(crate::Mark::Bold),
        "i" | "em" => Mark(crate::Mark::Italic),
        "u" => Mark(crate::Mark::Underline),
        "span" | "a" | "abbr" | "acronym" | "bdi" | "big" | "cite" | "code" | "data" | "dfn"
        | "font" | "ins" | "kbd" | "label" | "mark" | "q" | "samp" | "small" | "time" | "tt"
        | "var" => Plain,
        "html" | "body" | "head" => Through,
        "style" | "meta" | "title" | "link" | "base" => Ignored,
        "col" | "colgroup" | "wbr" => Empty,
        "sub" | "sup" | "s" | "strike" | "del" => {
            Refused("would change what the text says once its look is dropped")
        }
        "details" | "summary" => Refused("shows or hides text"),
        _ if FORM_TAGS.contains(&tag) => {
            Refused("is a form control: give it a data-ds-type to make it a field")
        }
        "img" => Picture,
        "map" | "area" | "picture" => Refused("isn't kept: use <img> with a data: URL"),
        "ruby" | "rp" | "rt" | "menuitem" => Refused("isn't kept"),
        "script" => Refused("is a script"),
        _ => Refused("isn't among the tags an HTML source can use"),
    }
}

/// The attribute names an ignored attribute is logged by; others are
/// logged as "other attributes".
const LOGGED_ATTRS: &[&str] = &[
    "abbr",
    "align",
    "aria-label",
    "bgcolor",
    "border",
    "cellpadding",
    "cellspacing",
    "charset",
    "class",
    "color",
    "content",
    "dir",
    "face",
    "headers",
    "height",
    "href",
    "http-equiv",
    "id",
    "lang",
    "media",
    "name",
    "nowrap",
    "rel",
    "role",
    "scope",
    "size",
    "summary",
    "tabindex",
    "target",
    "title",
    "translate",
    "type",
    "valign",
    "width",
];

/// The style properties a dropped declaration is logged by; others are
/// logged as "style other".
const LOGGED_STYLES: &[&str] = &[
    "background",
    "background-color",
    "border",
    "border-collapse",
    "border-color",
    "border-style",
    "border-width",
    "color",
    "display",
    "float",
    "font",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "height",
    "letter-spacing",
    "line-height",
    "list-style",
    "list-style-type",
    "margin",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "max-width",
    "min-width",
    "opacity",
    "padding",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "text-align",
    "text-decoration",
    "text-indent",
    "text-transform",
    "vertical-align",
    "visibility",
    "white-space",
    "width",
    "word-spacing",
];

/// `name` when it is in `list`, else `other`.
fn logged(name: &str, list: &[&str], other: &str) -> String {
    if list.contains(&name) { name } else { other }.to_owned()
}

const KINDS: [SpotKind; 12] = [
    SpotKind::Sign,
    SpotKind::Initial,
    SpotKind::Date,
    SpotKind::Name,
    SpotKind::Title,
    SpotKind::Company,
    SpotKind::Email,
    SpotKind::Text,
    SpotKind::Number,
    SpotKind::Checkbox,
    SpotKind::List,
    SpotKind::Note,
];

/// Attributes that change what a field's tab does, refused as JSON tabs
/// refuse them.
const REFUSED_SPOT_ATTRS: [&str; 6] = [
    "disabled",
    "pattern",
    "data-ds-conditional-parent",
    "data-ds-conditional-value",
    "data-ds-shared",
    "data-ds-shared-require-initial",
];

const SPOT_ATTRS: [&str; 11] = [
    "data-ds-type",
    "data-ds-role",
    "data-ds-recipient-id",
    "name",
    "title",
    "required",
    "width",
    "value",
    "checked",
    "readonly",
    "maxlength",
];

/// The options of a list field, and the characters of each one's text and
/// value: our choice, as `listItems` has no documented limit (#116).
const MAX_LIST_ITEMS: usize = 100;
const MAX_LIST_TEXT: usize = 100;

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// Parse in steps of 1 KiB, and stop once the tree is past a limit: each
/// tag costs the parser time in proportion to the depth, so a 2 MiB source
/// of nested tags would otherwise take minutes. The depth checked here is
/// four times the limit, since the parser can still move nodes up; the walk
/// applies the exact limit.
fn parse(source: &str) -> Result<Vec<Node>, Problems> {
    let mut parser = parse_document(Arena::default(), Default::default());
    let mut rest = source;
    while !rest.is_empty() {
        let mut end = rest.len().min(1024);
        while !rest.is_char_boundary(end) {
            end += 1
        }
        parser.process(StrTendril::from_slice(&rest[..end]));
        rest = &rest[end..];
        let arena = &parser.tokenizer.sink.sink;
        let message = if arena.nodes.borrow().len() > MAX_NODES + 1 {
            "The source has more than 20,000 nodes."
        } else if arena.deepest.get() > 4 * MAX_DEPTH {
            "The source nests elements more than 32 deep."
        } else {
            continue;
        };
        let mut problems = Problems::default();
        problems.add("source", Code::Limit, message);
        return Err(problems);
    }
    let nodes = parser.finish().nodes.into_inner();
    if nodes.len() > MAX_NODES + 1 {
        let mut problems = Problems::default();
        problems.add(
            "source",
            Code::Limit,
            "The source has more than 20,000 nodes.",
        );
        return Err(problems);
    }
    Ok(nodes)
}

/// A cell's span: a whole number of 1 to 12 columns, in digits only.
fn span(value: &str) -> Option<u16> {
    let v = value.trim_matches(is_space);
    if v.is_empty() || v.len() > 2 || !v.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u16 = v.parse().ok()?;
    (1..=MAX_COLUMNS as u16).contains(&n).then_some(n)
}

fn attr<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|a| a.name.ns == ns!() && &*a.name.local == name)
        .map(|a| &*a.value)
}

/// The place of the `index`th `tag` under `path`, for messages.
fn element(path: &str, tag: &str, index: usize) -> String {
    format!("{path}/{tag}[{index}]")
}

/// A list item or cell needs a block to lay out: an empty paragraph.
fn non_empty(blocks: Vec<FilledBlock>) -> Vec<FilledBlock> {
    if blocks.is_empty() {
        vec![Block::Paragraph {
            attrs: Default::default(),
            content: Vec::new(),
        }]
    } else {
        blocks
    }
}

// ------------------------------------------------------------ the flow

/// The inline elements and text bytes built so far, in every flow of a
/// reading, so that the reader stops at the first one past a limit
/// instead of building the whole document first (#125).
#[derive(Default)]
struct Budget {
    inlines: Cell<usize>,
    bytes: Cell<usize>,
    /// A limit was passed by elements that can't be removed any more: the
    /// reader stops.
    over_inlines: Cell<bool>,
    over_bytes: Cell<bool>,
    /// The most inline elements held at once, for the tests.
    #[cfg(test)]
    peak: Cell<usize>,
}

impl Budget {
    fn over(&self) -> bool {
        self.over_inlines.get() || self.over_bytes.get()
    }

    fn add(&self, inlines: usize, bytes: usize) {
        self.inlines.set(self.inlines.get() + inlines);
        self.bytes.set(self.bytes.get() + bytes);
        #[cfg(test)]
        self.peak.set(self.peak.get().max(self.inlines.get()));
    }

    fn remove(&self, inlines: usize, bytes: usize) {
        self.inlines.set(self.inlines.get() - inlines);
        self.bytes.set(self.bytes.get() - bytes);
    }
}

/// Blocks being built, with the inline run not yet made a paragraph.
struct Flow {
    blocks: Vec<FilledBlock>,
    inline: Vec<FilledInline>,
    /// The last thing written was white space, or nothing yet.
    space: bool,
    budget: Rc<Budget>,
    /// A heading's line: its breaks at the start and end are dropped.
    heading: bool,
    /// The run's leading and trailing hard breaks.
    lead: usize,
    tail: usize,
    /// `tail` before the run's last element, when that is a text.
    tail_before: usize,
    /// The spaces at the end of the run's last text, and whether that text
    /// is nothing else: `trim_end` drops them.
    tail_spaces: usize,
    blank: bool,
}

impl Flow {
    fn new(budget: &Rc<Budget>, heading: bool) -> Self {
        Self {
            blocks: Vec::new(),
            inline: Vec::new(),
            space: true,
            budget: budget.clone(),
            heading,
            lead: 0,
            tail: 0,
            tail_before: 0,
            tail_spaces: 0,
            blank: false,
        }
    }

    /// Text as a browser shows it: runs of white space are one space,
    /// except in `pre`, where each newline is a break.
    fn text(&mut self, text: &str, marks: &Marks, pre: bool) {
        if pre {
            for (i, line) in text.split('\n').enumerate() {
                if self.budget.over() {
                    break;
                }
                if i > 0 {
                    self.push_break();
                }
                self.push_text(line.trim_end_matches('\r'), marks);
            }
            self.space = false;
            return;
        }
        let mut out = String::new();
        for c in text.chars() {
            if is_space(c) {
                if !self.space {
                    out.push(' ');
                    self.space = true;
                }
            } else {
                out.push(c);
                self.space = false;
            }
        }
        self.push_text(&out, marks);
    }

    fn push_text(&mut self, text: &str, marks: &Marks) {
        if text.is_empty() || self.budget.over() {
            return;
        }
        let trailing = text.len() - text.trim_end_matches(' ').len();
        self.budget.add(0, text.len());
        if let Some(FilledInline::Text {
            text: last,
            marks: m,
        }) = self.inline.last_mut()
            && m == marks
        {
            last.push_str(text);
            if trailing == text.len() {
                self.tail_spaces += trailing;
            } else {
                self.tail_spaces = trailing;
                self.blank = false;
            }
            return self.check();
        }
        self.inline.push(FilledInline::Text {
            text: text.to_owned(),
            marks: marks.clone(),
        });
        self.budget.add(1, 0);
        self.tail_before = self.tail;
        self.tail = 0;
        self.tail_spaces = trailing;
        self.blank = trailing == text.len();
        self.check()
    }

    fn spot(&mut self, spot: Spot) {
        if self.budget.over() {
            return;
        }
        self.inline.push(FilledInline::Spot { attrs: spot });
        self.budget.add(1, 0);
        self.space = false;
        self.not_text();
        self.tail = 0;
        self.check()
    }

    fn push_break(&mut self) {
        if self.budget.over() {
            return;
        }
        if self.lead == self.inline.len() {
            self.lead += 1;
        }
        self.inline.push(FilledInline::HardBreak);
        self.budget.add(1, 0);
        self.not_text();
        self.tail += 1;
        self.check()
    }

    fn not_text(&mut self) {
        self.tail_spaces = 0;
        self.blank = false;
    }

    /// The elements and bytes built so far that may still be removed: the
    /// spaces `trim_end` drops, and a heading's outer breaks.
    fn removable(&self) -> (usize, usize) {
        let blank = usize::from(self.blank);
        let breaks = if !self.heading {
            0
        } else if blank == 1 {
            self.lead.min(self.inline.len() - 1) + self.tail_before
        } else {
            self.lead + self.tail
        };
        ((blank + breaks).min(self.inline.len()), self.tail_spaces)
    }

    /// Stop at the first element or byte past a limit that can't be
    /// removed again, so that no document accepted before is refused.
    fn check(&self) {
        let (inlines, bytes) = self.removable();
        if self.budget.inlines.get() - inlines > MAX_INLINES {
            self.budget.over_inlines.set(true)
        }
        if self.budget.bytes.get() - bytes > MAX_TEXT {
            self.budget.over_bytes.set(true)
        }
    }

    fn hard_break(&mut self) {
        self.trim_end();
        self.push_break();
        self.space = true;
    }

    /// Start a new line unless one has just started.
    fn line_break(&mut self) {
        if !matches!(self.inline.last(), None | Some(FilledInline::HardBreak)) {
            self.hard_break()
        }
    }

    fn trim_end(&mut self) {
        if let Some(FilledInline::Text { text, .. }) = self.inline.last_mut() {
            let len = text.trim_end_matches(' ').len();
            self.budget.remove(0, text.len() - len);
            text.truncate(len);
            if text.is_empty() {
                self.inline.pop();
                self.budget.remove(1, 0);
                self.tail = self.tail_before;
            }
            // What is now last stays: one trim follows each push.
            self.not_text();
        }
    }

    /// The inline run so far, without white space at its end.
    fn take_inline(&mut self) -> Vec<FilledInline> {
        self.trim_end();
        self.space = true;
        self.lead = 0;
        self.tail = 0;
        std::mem::take(&mut self.inline)
    }

    /// End the inline run: it becomes a paragraph if it holds anything.
    fn flush(&mut self) {
        let content = self.take_inline();
        if !content.is_empty() {
            self.blocks.push(Block::Paragraph {
                attrs: Default::default(),
                content,
            })
        }
    }

    fn finish(mut self) -> Vec<FilledBlock> {
        self.flush();
        self.blocks
    }
}

/// Where an element sits. Headings, rules and tables stand only at the top,
/// as the layout has them.
#[derive(Clone, Copy, Default)]
struct Place {
    lists: usize,
    cell: bool,
    heading: bool,
    /// In a table's leading rows of header cells, which repeat on each page.
    header_row: bool,
    depth: usize,
    pre: bool,
}

impl Place {
    fn top_only(self) -> Option<&'static str> {
        if self.heading {
            Some("can't be inside a heading")
        } else if self.cell {
            Some("can't be inside a table cell")
        } else if self.lists > 0 {
            Some("can't be inside a list")
        } else {
            None
        }
    }
}

/// Style properties that would size an `<img>` another way than its
/// attributes: refused on it, since dropping them would change the picture.
const IMAGE_SIZING: &[&str] = &[
    "width",
    "height",
    "max-width",
    "max-height",
    "min-width",
    "min-height",
    "inline-size",
    "block-size",
    "max-inline-size",
    "max-block-size",
    "min-inline-size",
    "min-block-size",
    "aspect-ratio",
    "object-fit",
    "object-position",
    "transform",
    "scale",
    "zoom",
    "clip-path",
    "clip",
];

/// CSS functions that show a picture (spec §3.4). In an inline style they
/// are refused by name: dropping them would hide a picture the sender meant
/// to show, and only `<img>` is read.
const PICTURE_FUNCTIONS: &[&str] = &[
    "url",
    "src",
    "image",
    "image-set",
    "-webkit-image-set",
    "cross-fade",
    "-webkit-cross-fade",
    "element",
    "-moz-element",
];

/// The first function of a lower-cased declaration value that shows a
/// picture, outside quoted text.
fn picture_function(value: &str) -> Option<&'static str> {
    let chars: Vec<char> = value.chars().collect();
    let mut quote = None;
    let mut name = String::new();
    // After `#` or `@` a name is a hash or an at-keyword, not a function.
    let mut hash = false;
    for &c in &chars {
        if let Some(q) = quote {
            if c == q {
                quote = None
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                name.clear();
                hash = false
            }
            '(' => {
                if let Some(f) = PICTURE_FUNCTIONS.iter().find(|f| **f == name && !hash) {
                    return Some(f);
                }
                name.clear();
                hash = false
            }
            '#' | '@' => {
                name.clear();
                hash = true
            }
            c if c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() => name.push(c),
            _ => {
                name.clear();
                hash = false
            }
        }
    }
    None
}

const CSS_WIDE: &[&str] = &["inherit", "initial", "unset", "revert", "revert-layer"];

const FONT_SIZE_WORDS: &[&str] = &[
    "xx-small",
    "x-small",
    "small",
    "medium",
    "large",
    "x-large",
    "xx-large",
    "xxx-large",
    "smaller",
    "larger",
    "math",
    "inherit",
    "initial",
    "unset",
    "revert",
    "revert-layer",
];

/// The declarations of an inline style, split on the `;`s that end one,
/// as CSS tokenizes them: comments go wherever they are outside a string
/// and an unquoted `url(…)`, whose quotes and comments are its own text. A
/// line break ends a string. After `#` or `@`, `url` is a hash or an
/// at-keyword, not a function name, so its bracket is an ordinary one
/// (PR #124 review 3.2). `None` when a string, comment, `url(…)` or
/// bracket is never closed or a bracket is closed by another kind: such a
/// style can't be read the way a browser reads it (PR #124 review 2.4).
fn declarations(style: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = style.chars().collect();
    let mut out = vec![String::new()];
    let mut open = Vec::<char>::new();
    let mut i = 0;
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii();
    while i < chars.len() {
        let c = chars[i];
        let cur = out.last_mut().expect("never empty");
        i += 1;
        match c {
            '"' | '\'' => {
                cur.push(c);
                loop {
                    let next = *chars.get(i)?;
                    i += 1;
                    if matches!(next, '\n' | '\r' | '\x0c') {
                        return None;
                    }
                    cur.push(next);
                    if next == c {
                        break;
                    }
                }
            }
            '/' if chars.get(i) == Some(&'*') => {
                i += 1;
                loop {
                    if chars.get(i)? == &'*' && chars.get(i + 1) == Some(&'/') {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                cur.push(' ')
            }
            '(' if i >= 4
                && chars[i - 4..i - 1]
                    .iter()
                    .collect::<String>()
                    .eq_ignore_ascii_case("url")
                && (i == 4 || !(ident(chars[i - 5]) || matches!(chars[i - 5], '#' | '@'))) =>
            {
                cur.push(c);
                let mut j = i;
                while chars.get(j).is_some_and(|c| c.is_whitespace()) {
                    j += 1;
                }
                if matches!(chars.get(j), Some('"' | '\'')) {
                    // `url("…")` is a function like any other.
                    open.push(')');
                    continue;
                }
                // An unquoted URL runs to its `)`, quotes and all.
                loop {
                    let next = *chars.get(i)?;
                    i += 1;
                    cur.push(next);
                    if next == ')' {
                        break;
                    }
                }
            }
            '(' | '[' | '{' => {
                open.push(match c {
                    '(' => ')',
                    '[' => ']',
                    _ => '}',
                });
                cur.push(c)
            }
            ')' | ']' | '}' => {
                if open.pop() != Some(c) {
                    return None;
                }
                cur.push(c)
            }
            ';' if open.is_empty() => out.push(String::new()),
            _ => cur.push(c),
        }
    }
    open.is_empty().then_some(out)
}

/// Drop hard breaks at the ends of a heading's lines.
fn trim_breaks(mut content: Vec<FilledInline>, budget: &Budget) -> Vec<FilledInline> {
    let before = content.len();
    while matches!(content.last(), Some(FilledInline::HardBreak)) {
        content.pop();
    }
    let lead = content
        .iter()
        .take_while(|i| matches!(i, FilledInline::HardBreak))
        .count();
    content.drain(..lead);
    budget.remove(before - content.len(), 0);
    content
}

/// The inline elements and text bytes in `body`.
fn counted(body: &[FilledBlock]) -> (usize, usize) {
    let (mut inlines, mut bytes) = (0usize, 0usize);
    let mut stack = vec![body];
    while let Some(blocks) = stack.pop() {
        for b in blocks {
            use Block::*;
            match b {
                Heading { content, .. } | Paragraph { content, .. } => {
                    for i in content {
                        inlines += 1;
                        if let FilledInline::Text { text, .. } = i {
                            bytes += text.len()
                        }
                    }
                }
                BulletList { content }
                | OrderedList { content, .. }
                | ListItem { content }
                | Table { content }
                | TableRow { content }
                | TableHeader { content, .. }
                | TableCell { content, .. }
                | KeepTogether { content } => stack.push(content),
                PageBreak | HorizontalRule | Image { .. } => (),
            }
        }
    }
    (inlines, bytes)
}

// ------------------------------------------------------------ the reader

struct Reader<'a> {
    nodes: Vec<Node>,
    settings: &'a HtmlSettings,
    recipients: &'a [HtmlRecipient],
    tabs: &'a [MarkerTab],
    remove: BTreeSet<&'a str>,
    problems: Problems,
    ignored: BTreeSet<String>,
    out_tabs: Vec<HtmlTab>,
    /// Every tab label the source or the request names: generated labels
    /// avoid them.
    labels: BTreeSet<String>,
    /// The labels given to spots so far.
    taken: BTreeSet<String>,
    /// The request tabs placed by a marker.
    placed: BTreeSet<usize>,
    /// The radios of request groups placed by a marker: the group's tab
    /// and the radio's value (#116).
    placed_radios: BTreeSet<(usize, String)>,
    roles: Vec<Role>,
    generated: BTreeMap<&'static str, usize>,
    /// Each radio group so far: its recipient, values, and whether one of
    /// its radios is checked (#116).
    groups: BTreeMap<String, RadioGroup>,
    spots: usize,
    /// The pictures so far, the bytes they take decoded and the bytes kept
    /// of them (#116).
    pictures: usize,
    decoded: u64,
    kept: usize,
    budget: Rc<Budget>,
}

/// What the reader knows of a radio group of the source.
struct RadioGroup {
    role: String,
    values: BTreeSet<String>,
    checked: bool,
}

/// Read an HTML source into the resolved document and its tabs. Every
/// refusal names the tag, attribute, style property, kind, marker or limit.
pub fn read_html(
    source: &str,
    settings: &HtmlSettings,
    recipients: &[HtmlRecipient],
    tabs: &[MarkerTab],
) -> Result<HtmlDocument, Problems> {
    read(source, settings, recipients, tabs, &Rc::default())
}

/// `read_html`, counting what it builds in `budget`.
fn read(
    source: &str,
    settings: &HtmlSettings,
    recipients: &[HtmlRecipient],
    tabs: &[MarkerTab],
    budget: &Rc<Budget>,
) -> Result<HtmlDocument, Problems> {
    let mut problems = Problems::default();
    if source.len() > MAX_SOURCE {
        problems.add("source", Code::Limit, "The source exceeds 2 MiB.");
        return Err(problems);
    }
    for (i, name) in settings.remove_empty_tags.iter().enumerate() {
        if !REMOVABLE.contains(&name.as_str()) {
            problems.add(
                &format!("removeEmptyTags/{i}"),
                Code::Invalid,
                &format!("removeEmptyTags can't name {name:?}: name block tags only."),
            )
        }
    }
    problems.result()?;
    let nodes = parse(source)?;
    let mut labels: BTreeSet<String> = tabs.iter().map(|t| t.tab_label.clone()).collect();
    for n in &nodes {
        if let Data::Element { attrs, .. } = &n.data
            && let Some(name) = attr(attrs, "name")
        {
            labels.insert(name.to_owned());
        }
    }
    let mut r = Reader {
        nodes,
        settings,
        recipients,
        tabs,
        remove: settings
            .remove_empty_tags
            .iter()
            .map(String::as_str)
            .collect(),
        problems: Problems::default(),
        ignored: BTreeSet::new(),
        out_tabs: Vec::new(),
        labels,
        taken: BTreeSet::new(),
        placed: BTreeSet::new(),
        placed_radios: BTreeSet::new(),
        roles: Vec::new(),
        generated: BTreeMap::new(),
        groups: BTreeMap::new(),
        spots: 0,
        pictures: 0,
        decoded: 0,
        kept: 0,
        budget: budget.clone(),
    };
    let language = r.language();
    let mut flow = Flow::new(budget, false);
    r.children(0, "", &mut flow, &Marks::new(), Place::default());
    let body = flow.finish();
    // Past a limit the reader stopped: markers further on weren't seen.
    if !budget.over() {
        r.unplaced();
    }
    if body.is_empty() && r.problems.first.is_empty() {
        r.problems
            .add("source", Code::Invalid, "The source has no text to show.")
    }
    r.limits(&body);
    r.problems.result()?;
    Ok(HtmlDocument {
        filled: Filled {
            version: 1,
            title: settings.title.clone(),
            language,
            page: settings.page.clone(),
            footer: Footer::default(),
            roles: r.roles,
            body,
        },
        tabs: r.out_tabs,
        ignored: r.ignored,
    })
}

impl Reader<'_> {
    fn language(&self) -> String {
        for n in &self.nodes[0].children {
            if let Data::Element { name, attrs } = &self.nodes[*n].data
                && &*name.local == "html"
                && let Some(lang) = attr(attrs, "lang")
                && crate::parse::language(lang)
            {
                return lang.to_owned();
            }
        }
        self.settings.language.clone()
    }

    fn children(&mut self, node: usize, path: &str, flow: &mut Flow, marks: &Marks, place: Place) {
        let mut counts = BTreeMap::<String, usize>::new();
        for c in self.nodes[node].children.clone() {
            if self.budget.over() {
                return;
            }
            match &self.nodes[c].data {
                Data::Text(t) => {
                    let t = t.clone();
                    self.text(&t, path, flow, marks, place)
                }
                Data::Element { name, .. } => {
                    let tag = name.local.to_string();
                    let n = counts.entry(tag.clone()).or_default();
                    *n += 1;
                    let p = element(path, &tag, *n);
                    self.element(c, &p, flow, marks, place)
                }
                Data::Document | Data::Other => (),
            }
        }
    }

    /// Text, with each `{{"tabLabel": "X"}}` marker in it made a spot.
    fn text(&mut self, text: &str, path: &str, flow: &mut Flow, marks: &Marks, place: Place) {
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            if self.budget.over() {
                return;
            }
            let head = rest[start + 2..].trim_start();
            // A marker's JSON starts with one of its keys, in any order.
            if !["\"tabLabel\"", "\"groupName\"", "\"value\""]
                .iter()
                .any(|k| head.starts_with(k))
            {
                flow.text(&rest[..start + 2], marks, place.pre);
                rest = &rest[start + 2..];
                continue;
            }
            flow.text(&rest[..start], marks, place.pre);
            let Some(end) = rest[start..].find("}}") else {
                return self.problems.add(
                    path,
                    Code::Invalid,
                    "A {{\"tabLabel\": …}} marker isn't closed with }}.",
                );
            };
            let json = &rest[start + 1..start + end + 1];
            rest = &rest[start + end + 2..];
            let map = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(json).ok();
            let text = |m: &BTreeMap<String, serde_json::Value>, k: &str| {
                m.get(k).and_then(|v| v.as_str()).map(str::to_owned)
            };
            let label = map
                .as_ref()
                .filter(|m| m.len() == 1)
                .and_then(|m| text(m, "tabLabel"));
            let radio = map
                .as_ref()
                .filter(|m| m.len() == 2)
                .and_then(|m| Some((text(m, "groupName")?, text(m, "value")?)));
            match (label, radio) {
                (Some(label), _) => self.marker(&label, path, flow, place),
                (None, Some((group, value))) => {
                    self.radio_marker(&group, &value, path, flow, place)
                }
                (None, None) => self.problems.add(
                    path,
                    Code::Invalid,
                    &format!(
                        "The marker {{{json}}} must be {{{{\"tabLabel\": \"…\"}}}} or {{{{\"groupName\": \"…\", \"value\": \"…\"}}}}."
                    ),
                ),
            }
        }
        flow.text(rest, marks, place.pre);
    }

    fn marker(&mut self, label: &str, path: &str, flow: &mut Flow, place: Place) {
        if label.len() > MAX_SPOT_ID {
            return self.problems.add(
                path,
                Code::Invalid,
                "A marker's tabLabel is at most 64 bytes in UTF-8.",
            );
        }
        // A radio group has no tabLabel: its radios have markers of their own.
        let found: Vec<_> = (0..self.tabs.len())
            .filter(|i| self.tabs[*i].kind != SpotKind::Radio && self.tabs[*i].tab_label == label)
            .collect();
        let index = match found[..] {
            [i] => i,
            [] => {
                return self.problems.add(
                    path,
                    Code::Reference,
                    &format!("No tab of this document has the tabLabel {label:?}."),
                );
            }
            _ => {
                return self.problems.add(
                    path,
                    Code::Duplicate,
                    &format!("Several tabs have the tabLabel {label:?}: a marker names one."),
                );
            }
        };
        if !self.placed.insert(index) {
            return self.problems.add(
                path,
                Code::Duplicate,
                &format!("The tab {label:?} has more than one marker."),
            );
        }
        let tab = &self.tabs[index];
        // A marker's tab already carries the envelope's recipient ID, not
        // the item's (PR #124 review 2.2).
        let Some(role) = self.recipient_by_id(&tab.recipient_id, path, true) else {
            return;
        };
        self.out_tabs.push(HtmlTab {
            spot: label.to_owned(),
            kind: tab.kind,
            recipient_id: tab.recipient_id.clone(),
            marker: Some(index),
            input: TabInput::default(),
        });
        let spot = Spot {
            id: label.to_owned(),
            role,
            kind: tab.kind,
            label: tab.label.clone(),
            required: tab.required,
            width: tab.width,
        };
        self.place_spot(spot, path, flow, place);
    }

    /// A `{{"groupName": "G", "value": "V"}}` marker: the radio `V` of the
    /// request's `radioGroupTabs` item `G` (#116, spec §5.2). Each radio is
    /// a spot of its own with a generated ID, as a radio tag's.
    fn radio_marker(
        &mut self,
        group: &str,
        value: &str,
        path: &str,
        flow: &mut Flow,
        place: Place,
    ) {
        let found: Vec<_> = (0..self.tabs.len())
            .filter(|i| {
                self.tabs[*i].kind == SpotKind::Radio
                    && self.tabs[*i].group_name.as_deref() == Some(group)
            })
            .collect();
        let index = match found[..] {
            [i] => i,
            [] => {
                return self.problems.add(
                    path,
                    Code::Reference,
                    &format!("No radio group of this document has the groupName {group:?}."),
                );
            }
            _ => {
                return self.problems.add(
                    path,
                    Code::Duplicate,
                    &format!(
                        "Several radio groups have the groupName {group:?}: a marker names one."
                    ),
                );
            }
        };
        if !self.tabs[index].values.iter().any(|v| v == value) {
            return self.problems.add(
                path,
                Code::Reference,
                &format!("The radio group {group:?} has no radio with the value {value:?}."),
            );
        }
        if !self.placed_radios.insert((index, value.to_owned())) {
            return self.problems.add(
                path,
                Code::Duplicate,
                &format!("The radio {value:?} of the group {group:?} has more than one marker."),
            );
        }
        self.placed.insert(index);
        let tab = &self.tabs[index];
        let Some(role) = self.recipient_by_id(&tab.recipient_id, path, true) else {
            return;
        };
        let id = self.generated_label(SpotKind::Radio);
        self.out_tabs.push(HtmlTab {
            spot: id.clone(),
            kind: SpotKind::Radio,
            recipient_id: tab.recipient_id.clone(),
            marker: Some(index),
            input: TabInput {
                group_name: Some(group.to_owned()),
                value: Some(value.to_owned()),
                ..Default::default()
            },
        });
        let spot = Spot {
            id,
            role,
            kind: SpotKind::Radio,
            label: Some(group.to_owned()),
            required: None,
            width: None,
        };
        self.place_spot(spot, path, flow, place);
    }

    fn place_spot(&mut self, spot: Spot, path: &str, flow: &mut Flow, place: Place) {
        self.spots += 1;
        if self.spots == MAX_SPOTS + 1 {
            self.problems
                .add(path, Code::Limit, "Use at most 1,000 fields.")
        }
        if place.header_row {
            self.problems.add(
                path,
                Code::Invalid,
                "A table's header rows repeat on each page, so they can't hold fields.",
            )
        }
        if !self.taken.insert(spot.id.clone()) {
            self.problems.add(
                path,
                Code::Duplicate,
                &format!(
                    "Two fields have the tabLabel {:?}: give each its own.",
                    spot.id
                ),
            )
        }
        flow.spot(spot);
    }

    /// The role of recipient `id`, added to the document's roles: `id` is
    /// the envelope's ID when `own`, otherwise one the source's tags name it
    /// by (a composite item's own ID).
    fn recipient_by_id(&mut self, id: &str, path: &str, own: bool) -> Option<String> {
        let found = self
            .recipients
            .iter()
            .find(|r| if own { r.id == id } else { r.named(id) });
        let Some(r) = found else {
            self.problems.add(
                path,
                Code::Reference,
                &format!("No recipient has the recipientId {id:?}."),
            );
            return None;
        };
        self.role(&r.clone(), path)
    }

    fn role(&mut self, r: &HtmlRecipient, path: &str) -> Option<String> {
        if !r.signer {
            self.problems.add(
                path,
                Code::Reference,
                &format!(
                    "Recipient {:?} doesn't sign, so it can't have fields.",
                    r.id
                ),
            );
            return None;
        }
        if !self.roles.iter().any(|x| x.id == r.id) {
            self.roles.push(Role {
                id: r.id.clone(),
                name: r
                    .role_name
                    .clone()
                    .unwrap_or_else(|| format!("Recipient {}", r.id)),
            })
        }
        Some(r.id.clone())
    }

    fn element(&mut self, node: usize, path: &str, flow: &mut Flow, marks: &Marks, place: Place) {
        let Data::Element { name, attrs } = &self.nodes[node].data else {
            return;
        };
        if self.budget.over() {
            return;
        }
        let tag = name.local.to_string();
        let html = name.ns == ns!(html);
        let attrs = attrs.clone();
        let place = Place {
            depth: place.depth + 1,
            ..place
        };
        if place.depth > MAX_DEPTH {
            return self.problems.add(
                path,
                Code::Limit,
                "The source nests elements more than 32 deep.",
            );
        }
        if !html {
            return self.problems.add(
                path,
                Code::Invalid,
                &format!("<{tag}> isn't among the tags an HTML source can use."),
            );
        }
        let spot = tag == "ds-signature" || attr(&attrs, "data-ds-type").is_some();
        if !self.attributes(&tag, &attrs, path, spot) {
            return;
        }
        if !spot && self.remove.contains(tag.as_str()) && !self.has_content(node) {
            return;
        }
        // A field doesn't make a refused tag safe: its text would still be
        // read as ordinary text.
        if spot
            && tag != "ds-signature"
            && !FORM_TAGS.contains(&tag.as_str())
            && let Class::Refused(why) = class(&tag)
        {
            return self
                .problems
                .add(path, Code::Invalid, &format!("<{tag}> {why}."));
        }
        if spot && tag == "img" {
            return self.problems.add(
                path,
                Code::Invalid,
                "A field can't be on <img>: put it on a <span> in the text.",
            );
        }
        if spot && matches!(class(&tag), Class::Ignored | Class::Empty) {
            // Such a tag is passed over, and a field on it would be lost.
            return self.problems.add(
                path,
                Code::Invalid,
                &format!("A field can't be on <{tag}>: put it on a <span> in the text."),
            );
        }
        if spot {
            self.spot(node, &tag, &attrs, path, flow, place);
            // A list's options are read as its items, never as text.
            if tag == "select" && attr(&attrs, "data-ds-type") == Some("list") {
                return;
            }
            // A note's text is its value, never read as text.
            if attr(&attrs, "data-ds-type") == Some("note") {
                return;
            }
            // `<ds-signature/>` isn't self-closing in HTML: what follows it
            // became its child. It stays after the field, as written.
            return self.children(node, path, flow, marks, place);
        }
        use Class::*;
        match class(&tag) {
            Refused(why) => self
                .problems
                .add(path, Code::Invalid, &format!("<{tag}> {why}.")),
            Ignored => {
                self.ignored.insert(format!("<{tag}>"));
            }
            Empty => (),
            Through | Plain => self.children(node, path, flow, marks, place),
            Mark(m) => {
                let mut inner = marks.clone();
                if !inner.contains(&m) {
                    inner.push(m);
                }
                self.children(node, path, flow, &inner, place)
            }
            Break => flow.hard_break(),
            Picture => self.picture(&attrs, path, flow, place),
            Paragraph => {
                let place = Place {
                    pre: place.pre || tag == "pre",
                    ..place
                };
                if place.heading {
                    // A paragraph inside a heading is a line of it.
                    if !flow.inline.is_empty() {
                        flow.hard_break();
                    }
                    return self.children(node, path, flow, marks, place);
                }
                flow.flush();
                self.children(node, path, flow, marks, place);
                flow.flush();
            }
            Heading(level) => {
                if let Some(why) = place.top_only() {
                    return self
                        .problems
                        .add(path, Code::Invalid, &format!("<{tag}> {why}."));
                }
                flow.flush();
                let mut inner = Flow::new(&self.budget, true);
                let place = Place {
                    heading: true,
                    ..place
                };
                self.children(node, path, &mut inner, marks, place);
                if !inner.blocks.is_empty() {
                    // Nothing in a heading may become a block of its own:
                    // it would be lost here.
                    return self.problems.add(
                        path,
                        Code::Invalid,
                        &format!("<{tag}> holds something that can't be inside a heading."),
                    );
                }
                let content = inner.take_inline();
                let content = trim_breaks(content, &self.budget);
                if !content.is_empty() {
                    flow.blocks.push(Block::Heading {
                        attrs: crate::Heading {
                            level,
                            text_align: None,
                        },
                        content,
                    })
                }
            }
            Rule => {
                if let Some(why) = place.top_only() {
                    return self
                        .problems
                        .add(path, Code::Invalid, &format!("<{tag}> {why}."));
                }
                flow.flush();
                flow.blocks.push(Block::HorizontalRule)
            }
            List(ordered) => self.list(node, path, flow, marks, place, ordered, &attrs),
            Table => {
                if let Some(why) = place.top_only() {
                    return self
                        .problems
                        .add(path, Code::Invalid, &format!("<{tag}> {why}."));
                }
                flow.flush();
                self.table(node, path, flow, marks, place);
            }
            Item | Section | Row | Cell(_) | Caption if place.heading => {
                // Like a paragraph inside a heading: a line of it.
                flow.line_break();
                self.children(node, path, flow, marks, place);
                flow.line_break();
            }
            Item | Section | Row | Cell(_) | Caption => {
                // Outside their list or table the parser drops these tags;
                // the text is a paragraph, as a browser shows it.
                flow.flush();
                self.children(node, path, flow, marks, place);
                flow.flush();
            }
        }
    }

    /// Whether an element has text or a field in it, children included.
    /// Without recursion: the parser sets no depth limit.
    fn has_content(&self, node: usize) -> bool {
        let mut stack = self.nodes[node].children.clone();
        while let Some(c) = stack.pop() {
            match &self.nodes[c].data {
                Data::Text(t) if !t.trim_matches(is_space).is_empty() => return true,
                Data::Element { name, attrs } => {
                    if &*name.local == "ds-signature"
                        || &*name.local == "img"
                        || attr(attrs, "data-ds-type").is_some()
                    {
                        return true;
                    }
                    stack.extend(&self.nodes[c].children)
                }
                _ => (),
            }
        }
        false
    }

    /// Check an element's attributes. False when the element is refused.
    fn attributes(&mut self, tag: &str, attrs: &[Attribute], path: &str, spot: bool) -> bool {
        let mut ok = true;
        for a in attrs {
            let name = &*a.name.local;
            let value = &*a.value;
            match name {
                "style" => ok &= self.style(value, path),
                "hidden" => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        "The attribute hidden would show text the sender hid.",
                    );
                    ok = false
                }
                "colspan" if span(value).is_none() => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        "colspan must be a whole number from 1 to 12.",
                    );
                    ok = false
                }
                "rowspan" if span(value).is_none() => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        "rowspan must be a whole number from 1 to 12.",
                    );
                    ok = false
                }
                "colspan" | "rowspan" => (),
                // Read by `picture`.
                "src" | "alt" | "width" | "height" if tag == "img" => (),
                "start" | "type" | "reversed" if tag == "ol" => (),
                "value" | "type" if tag == "li" => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        &format!(
                            "The attribute {name} isn't offered on <li>: the numbers would change."
                        ),
                    );
                    ok = false
                }
                "data-ds-type" if !spot => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        &format!("A field can't be on <{tag}>: put it on a <span> inside it."),
                    );
                    ok = false
                }
                "lang" if tag == "html" => (),
                _ if spot && REFUSED_SPOT_ATTRS.contains(&name) => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        &format!("The attribute {name} isn't offered on fields."),
                    );
                    ok = false
                }
                _ if spot && SPOT_ATTRS.contains(&name) => (),
                "type" if spot && tag == "input" => (),
                _ if name.starts_with("data-") => {
                    self.ignored.insert("data-*".into());
                }
                // Only names of a fixed list reach the log, never the
                // sender's own text.
                _ => {
                    self.ignored
                        .insert(logged(name, LOGGED_ATTRS, "other attributes"));
                }
            }
        }
        ok
    }

    /// An inline `style`: declarations that hide text are refused, the
    /// others dropped.
    fn style(&mut self, style: &str, path: &str) -> bool {
        if style.contains('\\') {
            self.problems.add(
                path,
                Code::Invalid,
                "A style attribute with escapes in it can't be read.",
            );
            return false;
        }
        let Some(declarations) = declarations(style) else {
            self.problems.add(
                path,
                Code::Invalid,
                "A style attribute with a quote, comment or bracket that is never closed can't be read.",
            );
            return false;
        };
        let mut ok = true;
        for d in declarations {
            let Some((prop, value)) = d.split_once(':') else {
                continue;
            };
            let prop = prop.trim().to_ascii_lowercase();
            let value = value.trim().to_ascii_lowercase();
            // CSS allows space between `!` and `important`.
            let value = match value.strip_suffix("important") {
                Some(v) if v.trim_end().ends_with('!') => v.trim_end().trim_end_matches('!').trim(),
                _ => value.as_str(),
            };
            let number = value
                .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
                .parse::<f64>();
            let strikes = match prop.as_str() {
                "text-decoration" | "text-decoration-line" => value.contains("line-through"),
                "vertical-align" => matches!(value, "sub" | "super"),
                _ => false,
            };
            if let Some(function) = picture_function(value) {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!(
                        "The style {prop} shows a picture with {function}(…), which isn't read: use <img> with a data: URL."
                    ),
                );
                ok = false;
                continue;
            }
            if strikes {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!(
                        "The style {prop}: {value} would change what the text says once its look is dropped."
                    ),
                );
                ok = false;
                continue;
            }
            let hidden_by = matches!(
                prop.as_str(),
                "display" | "visibility" | "content-visibility" | "opacity" | "font-size" | "font"
            );
            // A function (calc, var, …) or a size that isn't a plain number
            // or keyword can't be checked, so it isn't trusted.
            let unread = hidden_by
                && (value.contains('(')
                    || (prop == "font-size"
                        && number.is_err()
                        && !FONT_SIZE_WORDS.contains(&value))
                    || (prop == "opacity" && number.is_err() && !CSS_WIDE.contains(&value)));
            if unread {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("The style {prop}: {value} can't be read, so it could hide text."),
                );
                ok = false;
                continue;
            }
            let hides = match prop.as_str() {
                "display" => value == "none",
                "visibility" => value == "hidden" || value == "collapse",
                "content-visibility" => value == "hidden",
                "opacity" | "font-size" => number.is_ok_and(|v| v <= 0.),
                // The shorthand's size is its number before any `/`; a
                // weight is never 0 or less.
                "font" => value.split_whitespace().any(|t| {
                    t.split('/')
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
                        .parse::<f64>()
                        .is_ok_and(|v| v <= 0.)
                }),
                _ => false,
            };
            if hides {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("The style {prop}: {value} would show text the sender hid."),
                );
                ok = false
            } else if LOGGED_STYLES.contains(&prop.as_str()) {
                self.ignored.insert(format!("style {prop}"));
            } else {
                self.ignored.insert("style other".into());
            }
        }
        ok
    }

    /// An `<img>`: decoded and written again by [`picture::read_data_url`],
    /// then a block of its own where it stands (spec §3).
    fn picture(&mut self, attrs: &[Attribute], path: &str, flow: &mut Flow, place: Place) {
        use crate::picture::{self, PictureProblem};
        if place.heading {
            return self
                .problems
                .add(path, Code::Invalid, "<img> can't be inside a heading.");
        }
        if self.pictures >= picture::MAX_PICTURES {
            return self
                .problems
                .add(path, Code::Limit, "The source has more than 100 images.");
        }
        self.pictures += 1;
        let mut ok = true;
        let mut size = |name: &str| match attr(attrs, name) {
            None => None,
            Some(v) => match v.parse::<u32>() {
                Ok(n) if (1..=10_000).contains(&n) && v.bytes().all(|b| b.is_ascii_digit()) => {
                    Some(n)
                }
                _ => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        &format!(
                            "The attribute {name} of <img> must be a whole number of pixels from 1 to 10000."
                        ),
                    );
                    ok = false;
                    None
                }
            },
        };
        let (width, height) = (size("width"), size("height"));
        let alt = attr(attrs, "alt")
            .map(|a| a.trim_matches(is_space))
            .filter(|a| !a.is_empty());
        if alt.is_some_and(|a| a.chars().count() > 200 || !crate::parse::safe(a, false)) {
            self.problems.add(
                path,
                Code::Invalid,
                "The attribute alt of <img> must be at most 200 characters, without control or direction characters.",
            );
            ok = false
        }
        if let Some(style) = attr(attrs, "style") {
            for d in declarations(style).unwrap_or_default() {
                let prop = d
                    .split_once(':')
                    .map_or("", |(p, _)| p)
                    .trim()
                    .to_ascii_lowercase();
                if IMAGE_SIZING.contains(&prop.as_str()) {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        &format!(
                            "The style {prop} of <img> isn't read: size it with its width and height attributes."
                        ),
                    );
                    ok = false
                }
            }
        }
        let Some(src) = attr(attrs, "src") else {
            return self.problems.add(
                path,
                Code::Invalid,
                "<img> needs a src: a data: URL of a PNG, JPEG or GIF image.",
            );
        };
        if !ok {
            return;
        }
        let room = picture::MAX_DECODED - self.decoded;
        let p = match picture::read_data_url(src, room) {
            Ok(p) => p,
            Err(e) => {
                let (code, why) = match e {
                    PictureProblem::NotData => (
                        Code::Invalid,
                        "The src of <img> must be a data: URL of a PNG, JPEG or GIF image in base64.",
                    ),
                    PictureProblem::NotBase64 => {
                        (Code::Invalid, "The data: URL of <img> isn't valid base64.")
                    }
                    PictureProblem::TooLarge => (
                        Code::Limit,
                        "The image is larger than 4096 pixels a side or 16 million pixels, or the source's images take more than 64 MiB once decoded.",
                    ),
                    PictureProblem::Unreadable => (
                        Code::Invalid,
                        "The image can't be read as the format its data: URL names.",
                    ),
                };
                return self.problems.add(path, code, why);
            }
        };
        self.decoded += p.decoded();
        self.kept += p.bytes.len();
        if self.kept > picture::MAX_KEPT {
            return self.problems.add(
                path,
                Code::Limit,
                "The source's images take more than 8 MiB once written again.",
            );
        }
        let ratio = |n: u32, from: u32, to: u32| {
            ((u64::from(n) * u64::from(to) + u64::from(from) / 2) / u64::from(from)).max(1)
        };
        let (w, h) = match (width, height) {
            (Some(w), Some(h)) => (u64::from(w), u64::from(h)),
            (Some(w), None) => (u64::from(w), ratio(w, p.width, p.height)),
            (None, Some(h)) => (ratio(h, p.height, p.width), u64::from(h)),
            (None, None) => (u64::from(p.width), u64::from(p.height)),
        };
        // A size kept from the ratio can pass 10000: both shrink together.
        let over = w.max(h);
        let (w, h) = if over > 10_000 {
            ((w * 10_000 / over).max(1), (h * 10_000 / over).max(1))
        } else {
            (w, h)
        };
        flow.flush();
        flow.blocks.push(Block::Image {
            attrs: crate::Figure {
                format: p.format,
                data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &p.bytes),
                pixel_width: p.width,
                pixel_height: p.height,
                width: w as u32,
                height: h as u32,
                alt: alt.map(str::to_owned),
            },
        });
    }

    fn generated_label(&mut self, kind: SpotKind) -> String {
        loop {
            let n = self.generated.entry(kind.name()).or_default();
            *n += 1;
            let label = format!("{}_{n}", kind.name());
            if self.labels.insert(label.clone()) {
                return label;
            }
        }
    }

    /// Request tabs that no marker placed.
    fn unplaced(&mut self) {
        for (i, t) in self.tabs.iter().enumerate() {
            if let (SpotKind::Radio, Some(group)) = (t.kind, &t.group_name) {
                for v in &t.values {
                    if !self.placed_radios.contains(&(i, v.clone())) {
                        self.problems.add(
                            &format!("tabs/{i}"),
                            Code::Missing,
                            &format!(
                                "The radio {v:?} of the group {group:?} needs a {{{{\"groupName\": {group:?}, \"value\": {v:?}}}}} marker in the source."
                            ),
                        )
                    }
                }
                continue;
            }
            if self.placed.contains(&i) {
                continue;
            }
            let why = if t.anchor {
                " Anchors (anchorString) don't work in HTML sources: put the marker in the text."
            } else {
                ""
            };
            self.problems.add(
                &format!("tabs/{i}"),
                Code::Missing,
                &format!(
                    "The tab {:?} needs a {{{{\"tabLabel\": {:?}}}}} marker in the source.{why}",
                    t.tab_label, t.tab_label
                ),
            )
        }
    }

    /// The limits on text and inline elements, counted while building. A
    /// document read in full holds exactly what was counted.
    fn limits(&mut self, body: &[FilledBlock]) {
        // Every flow is finished, so nothing counted can be removed now:
        // the totals are exact, whatever the reader thought removable.
        let b = &self.budget;
        b.over_bytes
            .set(b.over_bytes.get() || b.bytes.get() > MAX_TEXT);
        b.over_inlines
            .set(b.over_inlines.get() || b.inlines.get() > MAX_INLINES);
        if self.budget.over_bytes.get() {
            self.problems
                .add("source", Code::Limit, "The text exceeds 2 MiB.")
        }
        if self.budget.over_inlines.get() {
            self.problems.add(
                "source",
                Code::Limit,
                "The document exceeds 100,000 inline elements.",
            )
        }
        if self.problems.first.is_empty() {
            debug_assert_eq!(
                counted(body),
                (self.budget.inlines.get(), self.budget.bytes.get())
            );
        }
    }

    /// The recipient a field's element names, or the only signer.
    fn spot_recipient(&mut self, attrs: &[Attribute], path: &str) -> Option<String> {
        match (
            attr(attrs, "data-ds-role"),
            attr(attrs, "data-ds-recipient-id"),
        ) {
            (Some(_), Some(_)) => {
                self.problems.add(
                    path,
                    Code::Invalid,
                    "Give data-ds-role or data-ds-recipient-id, not both.",
                );
                None
            }
            (None, Some(id)) => self.recipient_by_id(id, path, false),
            (Some(role), None) => {
                let found: Vec<_> = self
                    .recipients
                    .iter()
                    .filter(|r| r.has_role(role))
                    .cloned()
                    .collect();
                match &found[..] {
                    [r] => self.role(r, path),
                    [] => {
                        self.problems.add(
                            path,
                            Code::Reference,
                            &format!("No recipient has the roleName {role:?}."),
                        );
                        None
                    }
                    _ => {
                        self.problems.add(
                            path,
                            Code::Duplicate,
                            &format!("Several recipients have the roleName {role:?}."),
                        );
                        None
                    }
                }
            }
            (None, None) => {
                let signers: Vec<_> = self
                    .recipients
                    .iter()
                    .filter(|r| r.signer)
                    .cloned()
                    .collect();
                if let [r] = &signers[..] {
                    return self.role(r, path);
                }
                self.problems.add(
                    path,
                    Code::Invalid,
                    "The envelope hasn't exactly one signer: name this field's recipient with data-ds-role or data-ds-recipient-id.",
                );
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spot(
        &mut self,
        node: usize,
        tag: &str,
        attrs: &[Attribute],
        path: &str,
        flow: &mut Flow,
        place: Place,
    ) {
        let kind = match (tag, attr(attrs, "data-ds-type")) {
            ("ds-signature", None | Some("sign")) => SpotKind::Sign,
            (_, Some("radioGroup")) if tag != "ds-signature" => SpotKind::Radio,
            (_, Some(k)) if tag != "ds-signature" => match KINDS.iter().find(|x| x.name() == k) {
                Some(k) => *k,
                None => {
                    return self.problems.add(
                        path,
                        Code::Invalid,
                        &format!("data-ds-type {k:?} isn't a field kind of HTML sources."),
                    );
                }
            },
            (_, k) => {
                return self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("<ds-signature> is a signature: data-ds-type {k:?} contradicts it."),
                );
            }
        };
        let role = self.spot_recipient(attrs, path);
        let mut ok = role.is_some();
        let mut list_items = Vec::new();
        if kind == SpotKind::List {
            match self.list_items(node, tag, attrs, path) {
                Some(items) => list_items = items,
                None => ok = false,
            }
        }
        let mut note = None;
        if kind == SpotKind::Note {
            match self.note_text(node, attrs, path) {
                Some(text) => note = Some(text),
                None => ok = false,
            }
        }
        let mut radio = None;
        if kind == SpotKind::Radio {
            match self.radio(tag, attrs, path) {
                Some(value) => radio = Some(value),
                None => ok = false,
            }
        }
        let name = attr(attrs, "name");
        let title = attr(attrs, "title");
        if name.is_some_and(|n| !(1..=60).contains(&n.chars().count()) || n.len() > MAX_SPOT_ID) {
            self.problems.add(
                path,
                Code::Invalid,
                "name must be 1 to 60 characters, and at most 64 bytes in UTF-8.",
            );
            ok = false
        }
        if title.is_some_and(|t| !spot_label_ok(t) || t.is_empty()) {
            self.problems.add(
                path,
                Code::Invalid,
                "title must be 1 to 200 characters, without control or direction characters.",
            );
            ok = false
        }
        let required = match attr(attrs, "required").map(str::trim) {
            None => None,
            Some("" | "true" | "required") => Some(true),
            Some("false") => Some(false),
            Some(v) => {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("required {v:?} must be true or false."),
                );
                ok = false;
                None
            }
        };
        let width = match attr(attrs, "width").map(|w| w.trim().parse::<u16>()) {
            None => None,
            // A signature and a checkbox have a size of their own.
            Some(_) if matches!(kind, SpotKind::Sign | SpotKind::Checkbox | SpotKind::Radio) => {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("width isn't taken by a {} field.", kind.name()),
                );
                ok = false;
                None
            }
            Some(Ok(w)) if (24..=400).contains(&w) => Some(w),
            Some(_) => {
                self.problems.add(
                    path,
                    Code::Invalid,
                    "width must be whole points, 24 to 400.",
                );
                ok = false;
                None
            }
        };
        let (Some(role), true) = (role, ok) else {
            return;
        };
        if let (Some(value), Some(group)) = (&radio, name)
            && !self.radio_in_group(group, value, &role, attrs, path)
        {
            return;
        }
        // A radio's name is its group's: each radio is a spot of its own.
        let label = match name {
            Some(n) if kind != SpotKind::Radio => n.to_owned(),
            _ => self.generated_label(kind),
        };
        let flag = |a: &str| attr(attrs, a).map(|_| "true".to_owned());
        let input = TabInput {
            tab_label: (kind != SpotKind::Radio).then(|| label.clone()),
            group_name: (kind == SpotKind::Radio).then(|| name.unwrap_or_default().to_owned()),
            tooltip: title.map(str::to_owned),
            // The tab says what the spot means: required unless it is a
            // checkbox, as in the template format (spec §4).
            // A note is read-only: it has no `required` (spec §5.3).
            required: (kind != SpotKind::Note)
                .then(|| required.unwrap_or(kind != SpotKind::Checkbox).to_string()),
            width: width.map(|w| w.to_string()),
            value: note
                .or(radio)
                .or_else(|| attr(attrs, "value").map(str::to_owned)),
            selected: flag("checked"),
            locked: flag("readonly"),
            max_length: attr(attrs, "maxlength").map(str::to_owned),
            recipient_id: Some(role.clone()),
            list_items,
            ..Default::default()
        };
        self.out_tabs.push(HtmlTab {
            spot: label.clone(),
            kind,
            recipient_id: role.clone(),
            marker: None,
            input,
        });
        let spot = Spot {
            id: label,
            role,
            kind,
            label: title.or(name).map(str::to_owned),
            required,
            width,
        };
        self.place_spot(spot, path, flow, place)
    }

    /// The value of a radio (#116, spec §5.2): an `<input type="radio">`
    /// with a `name`, its group, and a `value` of 1 to 100 characters that
    /// can be shown as the choice's name. `maxlength` means nothing for a
    /// radio and is refused by name. `None` when a problem was added.
    fn radio(&mut self, tag: &str, attrs: &[Attribute], path: &str) -> Option<String> {
        let mut ok = true;
        let is_radio = attr(attrs, "type").is_some_and(|t| t.trim().eq_ignore_ascii_case("radio"));
        if tag != "input" || !is_radio {
            self.problems.add(
                path,
                Code::Invalid,
                "A radioGroup field is an <input type=\"radio\">.",
            );
            ok = false;
        }
        if attr(attrs, "name").is_none() {
            self.problems.add(
                path,
                Code::Invalid,
                "A radio needs a name: the radios of one name are one group.",
            );
            ok = false;
        }
        if attr(attrs, "maxlength").is_some() {
            self.problems
                .add(path, Code::Invalid, "maxlength isn't taken by a radio.");
            ok = false;
        }
        let value = attr(attrs, "value").unwrap_or_default();
        if value.trim_matches(is_space).is_empty()
            || value.chars().count() > MAX_LIST_TEXT
            || !spot_label_ok(value)
        {
            self.problems.add(
                path,
                Code::Invalid,
                "A radio's value must be 1 to 100 characters, without control or direction characters.",
            );
            ok = false;
        }
        ok.then(|| value.to_owned())
    }

    /// Adds a radio to its group: every radio of a group is for one
    /// recipient, has a value of its own, and at most one is `checked`.
    /// `false` when a problem was added.
    fn radio_in_group(
        &mut self,
        group: &str,
        value: &str,
        role: &str,
        attrs: &[Attribute],
        path: &str,
    ) -> bool {
        let checked = attr(attrs, "checked").is_some();
        if self
            .tabs
            .iter()
            .any(|t| t.kind == SpotKind::Radio && t.group_name.as_deref() == Some(group))
        {
            self.problems.add(
                path,
                Code::Duplicate,
                &format!(
                    "The request has a radio group {group:?}: radio tags name a group of their own."
                ),
            );
            return false;
        }
        let known = self
            .groups
            .entry(group.to_owned())
            .or_insert_with(|| RadioGroup {
                role: role.to_owned(),
                values: BTreeSet::new(),
                checked: false,
            });
        let problem = if known.role != role {
            Some(format!(
                "The radios of the group {group:?} are for different recipients: a group is one recipient's."
            ))
        } else if !known.values.insert(value.to_owned()) {
            Some(format!(
                "Two radios of the group {group:?} have the value {value:?}."
            ))
        } else if checked && known.checked {
            Some(format!(
                "More than one radio of the group {group:?} is checked."
            ))
        } else {
            known.checked |= checked;
            None
        };
        match problem {
            Some(text) => {
                self.problems.add(path, Code::Invalid, &text);
                false
            }
            None => true,
        }
    }

    /// The text of a `note` field: its `value`, or the text written inside
    /// it with its spaces collapsed as a browser shows it, not both (#116,
    /// spec §5.3). `required`, `readonly`, `maxlength` and `checked` mean
    /// nothing for a note and are refused by name. `None` when a problem was
    /// added.
    fn note_text(&mut self, node: usize, attrs: &[Attribute], path: &str) -> Option<String> {
        let mut ok = true;
        for a in ["required", "readonly", "maxlength", "checked"] {
            if attr(attrs, a).is_some() {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("{a} isn't taken by a note field: a note is read-only."),
                );
                ok = false;
            }
        }
        let mut inside = String::new();
        for c in &self.nodes[node].children {
            match &self.nodes[*c].data {
                Data::Text(t) => inside.push_str(t),
                Data::Element { .. } => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        "A note field holds only text, not other elements.",
                    );
                    ok = false;
                }
                Data::Document | Data::Other => (),
            }
        }
        let inside = inside
            .split(is_space)
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let text = match (attr(attrs, "value"), inside.is_empty()) {
            (Some(_), false) => {
                self.problems.add(
                    path,
                    Code::Invalid,
                    "Give a note field's text as value or inside it, not both.",
                );
                return None;
            }
            (Some(v), true) => v.to_owned(),
            (None, _) => inside,
        };
        if text.trim_matches(is_space).is_empty() {
            self.problems.add(
                path,
                Code::Invalid,
                "A note field needs its text: give value or write it inside.",
            );
            ok = false;
        }
        ok.then_some(text)
    }

    /// The items of a `list` field: the `<option>` children of its
    /// `<select>` (#116, spec §5.1). `None` when a problem was added.
    fn list_items(
        &mut self,
        node: usize,
        tag: &str,
        attrs: &[Attribute],
        path: &str,
    ) -> Option<Vec<ListItemInput>> {
        if tag != "select" {
            self.problems.add(
                path,
                Code::Invalid,
                "A list field is a <select> with <option> children.",
            );
            return None;
        }
        let mut ok = true;
        for a in ["value", "checked", "maxlength"] {
            if attr(attrs, a).is_some() {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("{a} isn't taken by a list field: mark the chosen <option> selected."),
                );
                ok = false;
            }
        }
        let mut items = Vec::new();
        let mut n = 0;
        for c in self.nodes[node].children.clone() {
            match &self.nodes[c].data {
                Data::Text(t) if t.trim_matches(is_space).is_empty() => (),
                Data::Text(_) => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        "A list field holds only <option> elements, not text.",
                    );
                    ok = false;
                }
                Data::Element { name, attrs } if &*name.local == "option" => {
                    n += 1;
                    let p = element(path, "option", n);
                    let attrs = attrs.clone();
                    match self.list_item(c, &attrs, &p) {
                        Some(item) => items.push(item),
                        None => ok = false,
                    }
                }
                Data::Element { name, .. } => {
                    let why = if &*name.local == "optgroup" {
                        "<optgroup> isn't read in a list field: put its options in the <select>."
                            .to_owned()
                    } else {
                        format!(
                            "A list field holds only <option> elements: <{}> isn't one.",
                            name.local
                        )
                    };
                    self.problems.add(path, Code::Invalid, &why);
                    ok = false;
                }
                Data::Document | Data::Other => (),
            }
        }
        if !(1..=MAX_LIST_ITEMS).contains(&n) {
            self.problems.add(
                path,
                Code::Limit,
                &format!("A list field has 1 to {MAX_LIST_ITEMS} options."),
            );
            ok = false;
        }
        if items.iter().filter(|i| i.selected.is_some()).count() > 1 {
            self.problems.add(
                path,
                Code::Invalid,
                "At most one option of a list field can be selected.",
            );
            ok = false;
        }
        ok.then_some(items)
    }

    /// One `<option>` of a list: its text and `value`, each 1 to 100
    /// characters, and whether it is `selected`.
    fn list_item(&mut self, node: usize, attrs: &[Attribute], path: &str) -> Option<ListItemInput> {
        let mut ok = true;
        for a in attrs {
            if !matches!(&*a.name.local, "value" | "selected") {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!(
                        "An <option> of a list field takes only value and selected: {} isn't read.",
                        a.name.local
                    ),
                );
                ok = false;
            }
        }
        let mut text = String::new();
        for c in &self.nodes[node].children {
            match &self.nodes[*c].data {
                Data::Text(t) => text.push_str(t),
                _ => ok = false,
            }
        }
        let text = text
            .split(is_space)
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let fits =
            |s: &str| !s.is_empty() && s.chars().count() <= MAX_LIST_TEXT && spot_label_ok(s);
        if !fits(&text) {
            self.problems.add(
                path,
                Code::Invalid,
                &format!("An <option>'s text must be 1 to {MAX_LIST_TEXT} characters, without control or direction characters."),
            );
            ok = false;
        }
        let value = attr(attrs, "value");
        if !value.is_some_and(fits) {
            self.problems.add(
                path,
                Code::Invalid,
                &format!("An <option> needs a value of 1 to {MAX_LIST_TEXT} characters, without control or direction characters."),
            );
            ok = false;
        }
        ok.then(|| ListItemInput {
            text: Some(text),
            value: value.map(str::to_owned),
            selected: attr(attrs, "selected").map(|_| "true".to_owned()),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn list(
        &mut self,
        node: usize,
        path: &str,
        flow: &mut Flow,
        marks: &Marks,
        place: Place,
        ordered: bool,
        attrs: &[Attribute],
    ) {
        if place.heading {
            return self
                .problems
                .add(path, Code::Invalid, "A list can't be inside a heading.");
        }
        if place.lists + 1 > MAX_LISTS {
            return self
                .problems
                .add(path, Code::Limit, "Lists can nest only six levels deep.");
        }
        flow.flush();
        let inner = Place {
            lists: place.lists + 1,
            pre: false,
            ..place
        };
        let mut items = Vec::new();
        let mut counts = BTreeMap::<String, usize>::new();
        for c in self.nodes[node].children.clone() {
            let (tag, attrs) = match &self.nodes[c].data {
                Data::Text(t) if t.trim_matches(is_space).is_empty() => continue,
                Data::Text(_) => {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        "Text can't be directly in a list: put it in an <li>.",
                    );
                    continue;
                }
                Data::Element { name, attrs } => (name.local.to_string(), attrs.clone()),
                _ => continue,
            };
            let n = counts.entry(tag.clone()).or_default();
            *n += 1;
            let p = element(path, &tag, *n);
            match class(&tag) {
                Class::Item => (),
                Class::Ignored | Class::Empty => {
                    self.element(c, &p, &mut Flow::new(&self.budget, false), marks, inner);
                    continue;
                }
                _ => {
                    self.problems.add(
                        &p,
                        Code::Invalid,
                        &format!("<{tag}> can't be directly in a list: put it in an <li>."),
                    );
                    continue;
                }
            }
            let item = Place {
                depth: inner.depth + 1,
                ..inner
            };
            if item.depth > MAX_DEPTH {
                self.problems.add(
                    &p,
                    Code::Limit,
                    "The source nests elements more than 32 deep.",
                );
                continue;
            }
            if !self.attributes(&tag, &attrs, &p, false)
                || self.remove.contains("li") && !self.has_content(c)
            {
                continue;
            }
            let mut f = Flow::new(&self.budget, false);
            self.children(c, &p, &mut f, marks, item);
            items.push(Block::ListItem {
                content: non_empty(f.finish()),
            })
        }
        if items.is_empty() {
            return;
        }
        if !ordered {
            return flow.blocks.push(Block::BulletList { content: items });
        }
        if let Some(attrs) = self.ordered(attrs, path, items.len()) {
            flow.blocks.push(Block::OrderedList {
                attrs,
                content: items,
            })
        }
    }

    fn ordered(&mut self, attrs: &[Attribute], path: &str, items: usize) -> Option<Ordered> {
        if attr(attrs, "reversed").is_some() {
            self.problems.add(
                path,
                Code::Invalid,
                "The attribute reversed isn't offered: the numbers would change.",
            );
            return None;
        }
        let start = match attr(attrs, "start").map(|s| s.trim().parse::<u16>()) {
            None => None,
            Some(Ok(n)) if n >= 1 => Some(n),
            Some(_) => {
                self.problems.add(
                    path,
                    Code::Invalid,
                    "start must be a whole number from 1 to 65535.",
                );
                return None;
            }
        };
        let style = match attr(attrs, "type") {
            None => None,
            Some(t @ ("1" | "a" | "A" | "i" | "I")) => Some(t.to_owned()),
            Some(t) => {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("type {t:?} isn't a list numbering: use 1, a, A, i or I."),
                );
                return None;
            }
        };
        let last = u64::from(start.unwrap_or(1)) + items as u64 - 1;
        if matches!(style.as_deref(), Some("i" | "I")) && last > 3999 {
            self.problems
                .add(path, Code::Invalid, "Roman numbering ends at 3999.");
            return None;
        }
        Some(Ordered { start, style })
    }

    /// The element children of `node` with their places, refusing text.
    fn elements(&mut self, node: usize, path: &str, what: &str) -> Vec<(usize, String, String)> {
        let mut out = Vec::new();
        let mut counts = BTreeMap::<String, usize>::new();
        for c in self.nodes[node].children.clone() {
            match &self.nodes[c].data {
                Data::Text(t) if !t.trim_matches(is_space).is_empty() => self.problems.add(
                    path,
                    Code::Invalid,
                    &format!("Text can't be directly in {what}: put it in a cell."),
                ),
                Data::Element { name, .. } => {
                    let tag = name.local.to_string();
                    let n = counts.entry(tag.clone()).or_default();
                    *n += 1;
                    out.push((c, element(path, &tag, *n), tag));
                }
                _ => (),
            }
        }
        out
    }

    fn attrs_of(&self, node: usize) -> Vec<Attribute> {
        match &self.nodes[node].data {
            Data::Element { attrs, .. } => attrs.clone(),
            _ => Vec::new(),
        }
    }

    /// Check the element at `place`, as `element` does for the others.
    fn enter(&mut self, node: usize, path: &str, tag: &str, place: Place) -> Option<Place> {
        let place = Place {
            depth: place.depth + 1,
            ..place
        };
        if place.depth > MAX_DEPTH {
            self.problems.add(
                path,
                Code::Limit,
                "The source nests elements more than 32 deep.",
            );
            return None;
        }
        let attrs = self.attrs_of(node);
        let removed = self.remove.contains(tag) && !self.has_content(node);
        (self.attributes(tag, &attrs, path, false) && !removed).then_some(place)
    }

    fn table(&mut self, node: usize, path: &str, flow: &mut Flow, marks: &Marks, place: Place) {
        let mut rows = Vec::new();
        for (c, p, tag) in self.elements(node, path, "a table") {
            match class(&tag) {
                Class::Row => rows.push((c, p, place)),
                Class::Section => {
                    let Some(inner) = self.enter(c, &p, &tag, place) else {
                        continue;
                    };
                    for (r, rp, rtag) in self.elements(c, &p, "a table") {
                        match class(&rtag) {
                            Class::Row => rows.push((r, rp, inner)),
                            Class::Ignored | Class::Empty => self.element(
                                r,
                                &rp,
                                &mut Flow::new(&self.budget, false),
                                marks,
                                inner,
                            ),
                            _ => self.problems.add(
                                &rp,
                                Code::Invalid,
                                &format!("<{rtag}> can't be directly in a table section."),
                            ),
                        }
                    }
                }
                Class::Caption => {
                    let Some(inner) = self.enter(c, &p, &tag, place) else {
                        continue;
                    };
                    flow.flush();
                    self.children(
                        c,
                        &p,
                        flow,
                        marks,
                        Place {
                            cell: true,
                            ..inner
                        },
                    );
                    flow.flush();
                }
                Class::Ignored | Class::Empty => {
                    self.element(c, &p, &mut Flow::new(&self.budget, false), marks, place)
                }
                _ => self.problems.add(
                    &p,
                    Code::Invalid,
                    &format!("<{tag}> can't be directly in a table."),
                ),
            }
        }
        let mut built = Vec::new();
        let mut header = true;
        for (row, p, place) in rows {
            let Some(place) = self.enter(row, &p, "tr", place) else {
                continue;
            };
            let cells = self.elements(row, &p, "a table row");
            header &= !cells.is_empty() && cells.iter().all(|(_, _, t)| t == "th");
            let mut out = Vec::new();
            for (c, cp, tag) in cells {
                let th = match class(&tag) {
                    Class::Cell(th) => th,
                    Class::Ignored | Class::Empty => {
                        self.element(c, &cp, &mut Flow::new(&self.budget, false), marks, place);
                        continue;
                    }
                    _ => {
                        self.problems.add(
                            &cp,
                            Code::Invalid,
                            &format!("<{tag}> can't be directly in a table row."),
                        );
                        continue;
                    }
                };
                let Some(inner) = self.enter(c, &cp, &tag, place) else {
                    continue;
                };
                let inner = Place {
                    cell: true,
                    header_row: header,
                    ..inner
                };
                let mut cell = Flow::new(&self.budget, false);
                self.children(c, &cp, &mut cell, marks, inner);
                let content = non_empty(cell.finish());
                let spans = |name| match &self.nodes[c].data {
                    Data::Element { attrs, .. } => attr(attrs, name).and_then(span),
                    _ => None,
                };
                let attrs = crate::model::Cell {
                    colspan: spans("colspan").unwrap_or(1),
                    rowspan: spans("rowspan").unwrap_or(1),
                    ..Default::default()
                };
                out.push(if th {
                    Block::TableHeader { attrs, content }
                } else {
                    Block::TableCell { attrs, content }
                });
            }
            built.push((out, p))
        }
        // A row without cells is left out, unless a cell spanning rows is in
        // the table: a browser counts such a row, and the spans need it.
        if !built.iter().flat_map(|(r, _)| r).any(|c| spans(c).1 > 1) {
            built.retain(|(r, _)| !r.is_empty());
        }
        let Some(short) = self.grid(&built) else {
            return;
        };
        let width = short.iter().map(|&(w, _)| w).max().unwrap_or(0);
        if width > MAX_COLUMNS {
            return self
                .problems
                .add(path, Code::Limit, "A table can have at most 12 columns.");
        }
        // Short rows get empty cells at their end, as a browser leaves the
        // space blank.
        let rows: Vec<_> = built
            .into_iter()
            .zip(short)
            .map(|((mut content, _), (_, blank))| {
                content.extend((0..blank).map(|_| Block::TableCell {
                    attrs: Default::default(),
                    content: non_empty(Vec::new()),
                }));
                Block::TableRow { content }
            })
            .collect();
        if !rows.is_empty() {
            flow.blocks.push(Block::Table { content: rows })
        }
    }
}

/// How many columns and rows a cell spans.
fn spans(cell: &FilledBlock) -> (usize, usize) {
    match cell {
        Block::TableCell { attrs, .. } | Block::TableHeader { attrs, .. } => {
            (usize::from(attrs.colspan), usize::from(attrs.rowspan))
        }
        _ => (1, 1),
    }
}

impl Reader<'_> {
    /// Place the cells of a table's rows on its grid, as a browser places
    /// them: each cell in the first column that no cell from a row above
    /// covers. For each row, the columns it reaches and how many empty cells
    /// its end needs to reach the widest row. A cell that overlaps another,
    /// a span below the last row, or an empty column before one a cell from
    /// above covers is refused, naming the row (#116, D-0241).
    fn grid(&mut self, rows: &[(Vec<FilledBlock>, String)]) -> Option<Vec<(usize, usize)>> {
        // For each column, how many rows below the current one a cell covers.
        let mut down: Vec<usize> = Vec::new();
        let mut taken: Vec<Vec<bool>> = Vec::with_capacity(rows.len());
        let mut ok = true;
        for (i, (cells, path)) in rows.iter().enumerate() {
            let mut used: Vec<bool> = down.iter().map(|&d| d > 0).collect();
            let mut col = 0;
            for cell in cells {
                while used.get(col).copied().unwrap_or(false) {
                    col += 1;
                }
                let (across, below) = spans(cell);
                if (col..col + across).any(|k| used.get(k).copied().unwrap_or(false)) {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        &format!(
                            "Row {} of the table has a cell that overlaps one coming down \
                             from a row above.",
                            i + 1
                        ),
                    );
                    ok = false;
                }
                if i + below > rows.len() {
                    self.problems.add(
                        path,
                        Code::Invalid,
                        &format!(
                            "Row {} of the table has a rowspan that reaches below the \
                             table's last row.",
                            i + 1
                        ),
                    );
                    ok = false;
                }
                if used.len() < col + across {
                    used.resize(col + across, false);
                    down.resize(col + across, 0);
                }
                for k in col..col + across {
                    used[k] = true;
                    // Set below, after this row's count goes down.
                    down[k] = down[k].max(below);
                }
                col += across;
            }
            for d in &mut down {
                *d = d.saturating_sub(1);
            }
            taken.push(used);
        }
        if !ok {
            return None;
        }
        let width = taken.iter().map(Vec::len).max().unwrap_or(0);
        let mut out = Vec::with_capacity(rows.len());
        for (i, (used, (_, path))) in taken.iter().zip(rows).enumerate() {
            let end = used.iter().rposition(|&u| u).map_or(0, |k| k + 1);
            if let Some(k) = used[..end].iter().position(|&u| !u) {
                self.problems.add(
                    path,
                    Code::Invalid,
                    &format!(
                        "Row {} of the table leaves column {} empty before a cell coming \
                         down from a row above.",
                        i + 1,
                        k + 1
                    ),
                );
                ok = false;
            }
            out.push((used.len(), width - end));
        }
        ok.then_some(out)
    }
}

#[cfg(test)]
mod tests {
    //! The limits counted while building (#125). Every document read in
    //! full also checks, in debug builds, that the count is what it holds.
    use super::*;

    fn settings() -> HtmlSettings {
        HtmlSettings {
            title: "Doc".into(),
            language: "en".into(),
            page: Page {
                size: PageSize::Letter,
                margin: 72.,
                font: Font::Serif,
                font_size: 11.,
            },
            remove_empty_tags: Vec::new(),
        }
    }

    fn read_counted(source: &str) -> (Result<HtmlDocument, Problems>, Rc<Budget>) {
        let budget = Rc::default();
        (read(source, &settings(), &[], &[], &budget), budget)
    }

    fn texts(r: Result<HtmlDocument, Problems>) -> Vec<String> {
        match r {
            Ok(_) => panic!("read"),
            Err(p) => p.first.iter().map(|p| p.text.clone()).collect(),
        }
    }

    const OVER: &str = "The document exceeds 100,000 inline elements.";

    /// `n` breaks in a `pre`, after an `x`: `n + 1` inline elements.
    fn breaks(n: usize) -> String {
        format!("<pre>x{}</pre>", "\n".repeat(n))
    }

    #[test]
    fn reader_stops_at_the_first_element_past_the_limit() {
        let (r, budget) = read_counted(&breaks(2 * MAX_INLINES));
        // Only the limit: the reader didn't go on to the rest.
        assert_eq!(texts(r), [OVER]);
        assert_eq!(budget.peak.get(), MAX_INLINES + 1);
        // What follows the stop isn't read, so isn't reported either.
        let (r, _) = read_counted(&format!("{}<p hidden>y</p>", breaks(MAX_INLINES)));
        assert_eq!(texts(r), [OVER]);
        // Nor is a marker further on missed.
        let tab = MarkerTab {
            kind: SpotKind::Text,
            recipient_id: "1".into(),
            tab_label: "t".into(),
            anchor: false,
            label: None,
            required: None,
            width: None,
            group_name: None,
            values: Vec::new(),
        };
        let signer = HtmlRecipient {
            id: "1".into(),
            role_name: None,
            signer: true,
            names: None,
            roles: None,
        };
        let source = format!("{}<p>{{{{\"tabLabel\": \"t\"}}}}</p>", breaks(MAX_INLINES));
        let r = read(&source, &settings(), &[signer], &[tab], &Rc::default());
        assert_eq!(texts(r), [OVER]);
    }

    /// Elements removed again after they were pushed don't count: a source
    /// that ends up just at the limit is read, one more is refused.
    #[test]
    fn removed_elements_dont_count() {
        let tails = [
            // A heading's breaks at its start and end, written as `br`.
            "<h1><br><br>a<br><br></h1>",
            // The same from a `pre`, the first newline being the parser's.
            "<h1><pre>\n\n\na\n\n</pre></h1>",
            // Breaks and then spaces at the end of a heading.
            "<h1><pre>a\n\n   </pre></h1>",
            // Spaces between breaks at the end of a heading.
            "<h1><pre>a\n\n   </pre><br></h1>",
            // A heading of breaks only, which holds nothing.
            "<h1><br><br><br></h1>",
            "<h1><pre>\n\n\n\n</pre></h1>",
            // Spaces at the end of a paragraph.
            "<pre>a<b>   </b></pre>",
            "<pre>a\n   </pre>",
        ];
        for tail in tails {
            let source = |n: usize| format!("{}{tail}", breaks(n));
            let (r, _) = read_counted(&source(0));
            let base = counted(&r.unwrap().filled.body).0;
            let n = MAX_INLINES - base;
            let (r, budget) = read_counted(&source(n));
            let doc = r.unwrap_or_else(|e| panic!("{tail}: {e:?}"));
            assert_eq!(counted(&doc.filled.body).0, MAX_INLINES, "{tail}");
            // The removed elements were built past the limit.
            assert!(budget.peak.get() > MAX_INLINES, "{tail}");
            let (r, _) = read_counted(&source(n + 1));
            assert_eq!(texts(r), [OVER], "{tail}");
        }
    }

    /// The same for text: spaces at the end of a line are dropped.
    #[test]
    fn removed_spaces_dont_count() {
        // `&nGt;` is 5 bytes of source and 6 of text, so text can pass
        // 2 MiB in a source that doesn't.
        let source = |a: usize, spaces: &str| {
            format!(
                "<pre>{}{}{spaces}</pre>",
                "&nGt;".repeat(1000),
                "a".repeat(a)
            )
        };
        let (r, _) = read_counted(&source(0, ""));
        let base = counted(&r.unwrap().filled.body).1;
        let a = MAX_TEXT - base;
        for spaces in ["", "   ", "<b>   </b>"] {
            let (r, budget) = read_counted(&source(a, spaces));
            let doc = r.unwrap_or_else(|e| panic!("{spaces}: {e:?}"));
            assert_eq!(counted(&doc.filled.body).1, MAX_TEXT);
            assert_eq!(budget.bytes.get(), MAX_TEXT);
            let (r, _) = read_counted(&source(a + 1, spaces));
            assert_eq!(texts(r), ["The text exceeds 2 MiB."], "{spaces}");
        }
    }
}
