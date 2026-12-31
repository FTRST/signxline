//! An envelope made from stored templates (Plan 2.1 spec §2.2, §5, §6).
//!
//! A function without input or output of its own: the request's
//! `envelopeDefinition` and the templates it names go in, as JSON, and one
//! plain `envelopeDefinition` comes out, or an error. The caller then runs
//! the ordinary create on it, so a template can't bring in what a create
//! refuses. The result holds copies: it never refers to a template.
//!
//! A stored template is handed in as an `envelopeDefinition` of its own
//! (`emailSubject`, `emailBlurb`, `documents`, `recipients` with their
//! `tabs`, `customFields`). Its documents are passed through as they are;
//! how their content reaches the create is the caller's.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

/// The most different stored templates one request may name (D-0218).
pub const MAX_STORED_TEMPLATES: usize = 100;

/// The most items of `compositeTemplates` one request may have (D-0218).
pub const MAX_COMPOSITE_TEMPLATES: usize = 1000;

/// The recipient lists a template's recipients are in, as a create takes
/// them.
pub const RECIPIENT_LISTS: [&str; 4] = [
    "signers",
    "carbonCopies",
    "certifiedDeliveries",
    "inPersonSigners",
];

/// The tab lists matched by place, not by label (spec §5.2).
pub const PLACED_LISTS: [&str; 5] = [
    "signHereTabs",
    "initialHereTabs",
    "companyTabs",
    "envelopeIdTabs",
    "fullNameTabs",
];

/// Why a request can't be made into an envelope.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FromTemplateError {
    /// `INVALID_REQUEST_PARAMETER`, with the path of what is wrong.
    #[error("invalid request parameter at {path}")]
    InvalidRequestParameter { path: String },
    /// `INVALID_USERNAME_FOR_RECIPIENT`, with the role name.
    #[error("invalid user name for recipient {role}")]
    InvalidUserName { role: String },
    /// `INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`, with the role name.
    #[error("invalid email address for recipient {role}")]
    InvalidEmail { role: String },
    /// `TEMPLATE_DOES_NOT_EXIST`: the request names a template not handed in.
    #[error("template does not exist")]
    TemplateDoesNotExist { template_id: String },
}

fn invalid(path: impl Into<String>) -> FromTemplateError {
    FromTemplateError::InvalidRequestParameter { path: path.into() }
}

/// What came out: the plain definition and what the audit event and the
/// log of ignored fields say.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// An ordinary `envelopeDefinition`, without `templateId`,
    /// `templateRoles` or `compositeTemplates`.
    pub definition: Value,
    /// The roles left out because they had neither a name nor an address.
    pub roles_left_out: Vec<String>,
    /// The paths of the items left out without a word in the answer (an
    /// item of a role's tabs with neither a label nor a place).
    pub ignored: Vec<String>,
    /// The stored templates used, each once, in the order first named.
    pub templates_used: Vec<String>,
    /// Brand IDs and locks in the order the templates apply.
    pub brands: Vec<(String, bool)>,
    /// Where each document of the definition comes from, in its order.
    pub documents: Vec<DocumentSource>,
}

/// Where a document of the resolved definition comes from: its content is
/// the caller's to find there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSource {
    /// Its `documentId` in the resolved definition.
    pub document_id: String,
    /// What it was.
    pub from: DocumentFrom,
    /// For a document of a composite item, the recipients of that item
    /// only: each one's `recipientId` in the resolved definition, with the
    /// IDs and roles the item named it by. An HTML source's tags name its
    /// item's recipients by those (Plan 2.4, PR #124 review 1 and 2.3).
    /// `None` outside `compositeTemplates`.
    pub recipients: Option<BTreeMap<String, ItemRecipient>>,
}

/// A recipient of a composite item, as the item named it. An ID or role
/// the item gives several recipients names none of them, so it is in
/// neither set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemRecipient {
    /// The item's `recipientId`s for it.
    pub ids: BTreeSet<String>,
    /// The item's `roleName`s for it.
    pub roles: BTreeSet<String>,
}

/// The origin of a resolved document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentFrom {
    /// A document of a stored template, by that template's `documentId`.
    Template {
        template_id: String,
        document_id: String,
    },
    /// A document sent in the request: the `document` of item `item` of
    /// `compositeTemplates`, or one of its inline templates' `documents`. Its
    /// `documentId` is the one sent, which a multipart part names.
    Request {
        item: usize,
        composite_template_id: Option<String>,
        document_id: String,
    },
}

/// Whether the request is made from templates.
pub fn uses_templates(request: &Value) -> bool {
    present(request, "templateId")
        || present(request, "templateRoles")
        || present(request, "compositeTemplates")
}

/// A field that is there and not `null`.
fn present(v: &Value, key: &str) -> bool {
    v.get(key).is_some_and(|x| !x.is_null())
}

/// The signing group a role or a recipient names. An empty ID names none.
fn group_of(id: Option<&Value>) -> Option<&Value> {
    id.filter(|id| !id.is_null() && *id != "")
}

fn non_empty(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

/// The stored templates the request names, each once, in the order first
/// named. More than [`MAX_STORED_TEMPLATES`] is `INVALID_REQUEST_PARAMETER`.
pub fn template_ids(request: &Value) -> Result<Vec<String>, FromTemplateError> {
    let mut ids: Vec<String> = Vec::new();
    let mut add = |id: &Value, path: String| -> Result<(), FromTemplateError> {
        let id = id
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid(path))?;
        if !ids.iter().any(|x| x == id) {
            if ids.len() == MAX_STORED_TEMPLATES {
                return Err(invalid("compositeTemplates"));
            }
            ids.push(id.to_owned());
        }
        Ok(())
    };
    if let Some(id) = request.get("templateId").filter(|v| !v.is_null()) {
        add(id, "templateId".to_owned())?;
    }
    if let Some(items) = request.get("compositeTemplates").and_then(Value::as_array) {
        for (i, item) in items.iter().enumerate() {
            if let Some(servers) = item.get("serverTemplates").and_then(Value::as_array) {
                for (j, s) in servers.iter().enumerate() {
                    add(
                        s.get("templateId").unwrap_or(&Value::Null),
                        format!("compositeTemplates[{i}].serverTemplates[{j}].templateId"),
                    )?;
                }
            }
        }
    }

    Ok(ids)
}

/// Makes the request into one plain definition. `templates` maps each ID of
/// [`template_ids`] to the stored template's definition; an ID it lacks is
/// `TEMPLATE_DOES_NOT_EXIST`.
pub fn resolve(
    request: &Value,
    templates: &BTreeMap<String, Value>,
) -> Result<Resolved, FromTemplateError> {
    let request = request
        .as_object()
        .ok_or_else(|| invalid("envelopeDefinition"))?;
    if request
        .get("compositeTemplates")
        .is_some_and(|v| !v.is_null())
    {
        return resolve_composite(request, templates);
    }
    let Some(id) = request.get("templateId").filter(|v| !v.is_null()) else {
        return Err(invalid("templateRoles"));
    };
    for field in ["documents", "recipients"] {
        if request.get(field).is_some_and(|v| !v.is_null()) {
            return Err(invalid(field));
        }
    }
    let id = id
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("templateId"))?;
    let template = templates
        .get(id)
        .ok_or_else(|| FromTemplateError::TemplateDoesNotExist {
            template_id: id.to_owned(),
        })?;
    let mut out = Out::default();
    out.brand(template)?;
    let mut recipients = template
        .get("recipients")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let roles = match request.get("templateRoles") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(roles)) => roles.clone(),
        Some(_) => return Err(invalid("templateRoles")),
    };
    apply_roles(&mut recipients, &roles, "templateRoles", &mut out)?;
    leave_out_unfilled(&mut recipients, &mut out)?;

    let mut definition = request.clone();
    definition.remove("templateId");
    definition.remove("templateRoles");
    for field in ["emailSubject", "emailBlurb"] {
        if !non_empty(request.get(field)) {
            match template.get(field) {
                Some(v) if !v.is_null() => {
                    definition.insert(field.to_owned(), v.clone());
                }
                _ => {
                    definition.remove(field);
                }
            }
        }
    }
    if let Some(docs) = template.get("documents").filter(|v| !v.is_null()) {
        let mut docs = docs.clone();
        drop_assignments(&mut docs, &recipients)?;
        definition.insert("documents".to_owned(), docs);
    }
    definition.insert("recipients".to_owned(), recipients);
    match merge_custom_fields(template.get("customFields"), request.get("customFields")) {
        Some(f) => definition.insert("customFields".to_owned(), f),
        None => definition.remove("customFields"),
    };
    let documents = documents_of(template)
        .iter()
        .filter_map(|d| text(d.get("documentId")))
        .map(|d| DocumentSource {
            document_id: d.clone(),
            from: DocumentFrom::Template {
                template_id: id.to_owned(),
                document_id: d,
            },
            recipients: None,
        })
        .collect();
    Ok(Resolved {
        definition: Value::Object(definition),
        roles_left_out: out.left_out,
        ignored: out.ignored,
        brands: out.brands,
        templates_used: vec![id.to_owned()],
        documents,
    })
}

fn documents_of(v: &Value) -> &[Value] {
    v.get("documents")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

#[derive(Default)]
struct Out {
    brands: Vec<(String, bool)>,
    documents: usize,
    recipients: usize,
    tabs: usize,
    left_out: Vec<String>,
    ignored: Vec<String>,
}

impl Out {
    fn brand(&mut self, envelope: &Value) -> Result<(), FromTemplateError> {
        if let Some(id) = envelope.get("brandId").filter(|v| !v.is_null() && *v != "") {
            let id = id.as_str().ok_or_else(|| invalid("brandId"))?;
            let locked = match envelope.get("brandLock") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(Value::String(s)) => s
                    .to_ascii_lowercase()
                    .parse()
                    .map_err(|_| invalid("brandLock"))?,
                _ => return Err(invalid("brandLock")),
            };
            self.brands.push((id.to_owned(), locked));
        }
        Ok(())
    }
}

/// The name and address fields of a recipient list.
fn person_fields(list: &str) -> (&'static str, &'static str) {
    if list == "inPersonSigners" {
        ("hostName", "hostEmail")
    } else {
        ("name", "email")
    }
}

/// Where the template's recipient with this role is: its list and index.
fn find_role(recipients: &Value, role: &str) -> Option<(&'static str, usize)> {
    for list in RECIPIENT_LISTS {
        if let Some(items) = recipients.get(list).and_then(Value::as_array)
            && let Some(i) = items
                .iter()
                .position(|r| r.get("roleName").and_then(Value::as_str) == Some(role))
        {
            return Some((list, i));
        }
    }
    None
}

/// Applies `templateRoles` (spec §5.1): each role to the template's
/// recipient with the same `roleName`, byte for byte.
fn apply_roles(
    recipients: &mut Value,
    roles: &[Value],
    at: &str,
    out: &mut Out,
) -> Result<(), FromTemplateError> {
    let mut seen = BTreeSet::new();
    for (i, role) in roles.iter().enumerate() {
        let path = format!("{at}[{i}]");
        let role = role.as_object().ok_or_else(|| invalid(path.clone()))?;
        let name = role
            .get("roleName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid(format!("{path}.roleName")))?;
        if !seen.insert(name.to_owned()) {
            return Err(invalid(format!("{path}.roleName")));
        }
        let (list, index) =
            find_role(recipients, name).ok_or_else(|| invalid(format!("{path}.roleName")))?;
        let (name_field, email_field) = person_fields(list);
        let target = recipients[list][index]
            .as_object_mut()
            .ok_or_else(|| invalid(format!("{path}.roleName")))?;
        if let Some(id) = group_of(role.get("signingGroupId")) {
            if group_of(target.get("signingGroupId"))
                .is_some_and(|old| text(Some(old)) != text(Some(id)))
            {
                return Err(invalid(format!("{path}.signingGroupId")));
            }
            target.insert("signingGroupId".into(), id.clone());
        }
        for keys in [&PHONE_FIELDS[..3], &PHONE_FIELDS[3..]] {
            if keys.iter().any(|k| role.get(*k).is_some()) {
                for &k in keys {
                    target.remove(k);
                    if let Some(v) = role.get(k) {
                        target.insert(k.to_owned(), v.clone());
                    }
                }
            }
        }
        // The role's `name` and `email` are the person; on an in-person
        // signer they are its host.
        let pairs: [(&str, &str, Same); 2] = [
            ("name", name_field, same_name),
            ("email", email_field, same_email),
        ];
        for (from, to, same) in pairs {
            let Some(sent) = role
                .get(from)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            match target
                .get(to)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(stored) if !same(stored, sent) => {
                    return Err(FromTemplateError::InvalidUserName {
                        role: name.to_owned(),
                    });
                }
                Some(_) => {}
                None => {
                    target.insert(to.to_owned(), Value::String(sent.to_owned()));
                }
            }
        }
        if list == "inPersonSigners"
            && let Some(v) = role.get("inPersonSignerName").filter(|v| !v.is_null())
        {
            target.insert("signerName".to_owned(), v.clone());
        }
        for field in [
            "clientUserId",
            "routingOrder",
            "accessCode",
            "emailNotification",
        ] {
            if let Some(v) = role.get(field).filter(|v| !v.is_null()) {
                target.insert(field.to_owned(), v.clone());
            }
        }
        if let Some(tabs) = role.get("tabs").filter(|v| !v.is_null()) {
            apply_tabs(target, tabs, &format!("{path}.tabs"), out)?;
        }
    }
    Ok(())
}

/// How two values of a role's person field are compared.
type Same = fn(&str, &str) -> bool;

fn same_name(a: &str, b: &str) -> bool {
    a == b
}

/// Addresses are compared without the case of their ASCII letters (our
/// choice, spec §5.1): mail systems treat them so.
fn same_email(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn is_true(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// The table of spec §5.1: a recipient with neither a name nor an address is
/// left out (or `INVALID_USERNAME_FOR_RECIPIENT` if `templateRequired`); one
/// with only an address is `INVALID_USERNAME_FOR_RECIPIENT`; one with only a
/// name is `INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`.
fn leave_out_unfilled(recipients: &mut Value, out: &mut Out) -> Result<(), FromTemplateError> {
    for list in RECIPIENT_LISTS {
        let (name_field, email_field) = person_fields(list);
        let Some(items) = recipients.get_mut(list).and_then(Value::as_array_mut) else {
            continue;
        };
        let mut kept = Vec::with_capacity(items.len());
        for r in items.drain(..) {
            let role = r
                .get("roleName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if group_of(r.get("signingGroupId")).is_some() {
                kept.push(r);
                continue;
            }
            match (
                non_empty(r.get(name_field)),
                non_empty(r.get(email_field)) || r["phoneNumber"].is_object(),
            ) {
                (true, true) => kept.push(r),
                (false, false) => {
                    if is_true(r.get("templateRequired")) {
                        return Err(FromTemplateError::InvalidUserName { role });
                    }
                    out.left_out.push(role);
                }
                (false, true) => return Err(FromTemplateError::InvalidUserName { role }),
                (true, false) => return Err(FromTemplateError::InvalidEmail { role }),
            }
        }
        *items = kept;
    }
    Ok(())
}

/// A JSON scalar as text, for comparing IDs and positions that may be sent
/// as strings or numbers.
fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Whether a tab item says where it goes: a position or an anchor.
fn has_place(item: &Value) -> bool {
    (present(item, "xPosition") && present(item, "yPosition"))
        || non_empty(item.get("anchorString"))
}

/// Whether a stored tab is on the document the item names, if it names one.
fn on_document(item: &Value, tab: &Value) -> bool {
    match text(item.get("documentId")) {
        Some(doc) => text(tab.get("documentId")).as_deref() == Some(doc.as_str()),
        None => true,
    }
}

/// What is sent replaces what is stored, field by field.
fn overlay(tab: &mut Value, item: &Value) {
    if let (Some(tab), Some(item)) = (tab.as_object_mut(), item.as_object()) {
        for (k, v) in item {
            tab.insert(k.clone(), v.clone());
        }
    }
}

/// A list of the object, made an empty array if absent or `null`.
fn list_in<'a>(
    object: &'a mut Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<&'a mut Vec<Value>, FromTemplateError> {
    let entry = object
        .entry(key.to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if entry.is_null() {
        *entry = Value::Array(Vec::new());
    }
    entry.as_array_mut().ok_or_else(|| invalid(path))
}

/// A role may choose an option without repeating the template's list.
/// Keep the stored spelling. Never guess between two possible choices.
fn select_option(tab: &mut Value, item: &Value, path: &str) -> Result<(), FromTemplateError> {
    let Some(value) = item.get("value").and_then(Value::as_str) else {
        return Ok(());
    };
    if item.get("listItems").is_some() {
        return Ok(());
    }
    let bad = || invalid(format!("{path}.value"));
    let options = tab
        .get_mut("listItems")
        .and_then(Value::as_array_mut)
        .ok_or_else(bad)?;
    let exact = options.iter().any(|o| o["value"] == value);
    let mut found = false;
    for option in options {
        // An empty value clears the choice, also when an option has none.
        let selected = !value.is_empty()
            && option["value"].as_str().is_some_and(|v| {
                if exact {
                    v == value
                } else {
                    v.eq_ignore_ascii_case(value)
                }
            });
        if selected && found {
            return Err(bad());
        }
        found |= selected;
        option
            .as_object_mut()
            .ok_or_else(bad)?
            .insert("selected".into(), Value::String(selected.to_string()));
    }
    if !found && !value.is_empty() {
        return Err(bad());
    }
    Ok(())
}

/// Applies a role's tabs to its recipient (spec §5.2, D-0214).
fn apply_tabs(
    recipient: &mut Map<String, Value>,
    tabs: &Value,
    at: &str,
    out: &mut Out,
) -> Result<(), FromTemplateError> {
    let tabs = tabs.as_object().ok_or_else(|| invalid(at))?;
    let stored = recipient
        .entry("tabs")
        .or_insert_with(|| Value::Object(Map::new()));
    if stored.is_null() {
        *stored = Value::Object(Map::new());
    }
    let stored = stored.as_object_mut().ok_or_else(|| invalid(at))?;
    for (list, items) in tabs {
        if items.is_null() {
            continue;
        }
        let list_path = format!("{at}.{list}");
        let items = items.as_array().ok_or_else(|| invalid(list_path.clone()))?;
        let current = list_in(stored, list, &list_path)?;
        for (k, item) in items.iter().enumerate() {
            let path = format!("{list_path}[{k}]");
            if list == "radioGroupTabs" {
                apply_group(current, item, &path, out)?;
                continue;
            }
            let matched: Vec<usize> = if PLACED_LISTS.contains(&list.as_str()) {
                positions(current, |t| same_place(item, t))
            } else {
                match item.get("tabLabel").and_then(Value::as_str) {
                    Some(label) if !label.is_empty() => positions(current, |t| {
                        t.get("tabLabel").and_then(Value::as_str) == Some(label)
                            && on_document(item, t)
                    }),
                    _ => Vec::new(),
                }
            };
            if !matched.is_empty() {
                for i in matched {
                    if list == "listTabs" {
                        select_option(&mut current[i], item, &path)?;
                    }
                    overlay(&mut current[i], item);
                }
            } else if has_place(item) {
                current.push(item.clone());
            } else if non_empty(item.get("tabLabel")) {
                return Err(invalid(path));
            } else {
                out.ignored.push(path);
            }
        }
    }
    Ok(())
}

fn positions(items: &[Value], keep: impl Fn(&Value) -> bool) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, t)| keep(t))
        .map(|(i, _)| i)
        .collect()
}

/// A tab at the same page and position, on the same document if the item
/// names one.
fn same_place(item: &Value, tab: &Value) -> bool {
    let at = |v: &Value, f: &str| text(v.get(f));
    let (Some(x), Some(y)) = (at(item, "xPosition"), at(item, "yPosition")) else {
        return false;
    };
    on_document(item, tab)
        && at(tab, "xPosition") == Some(x)
        && at(tab, "yPosition") == Some(y)
        && at(item, "pageNumber") == at(tab, "pageNumber")
}

/// A radio group matches by `groupName` (and document), each radio sent the
/// radio with the same `value`. A group or radio without a match is added
/// when it has a place; else it is an error, or, without a group name, left
/// out and logged.
fn apply_group(
    current: &mut Vec<Value>,
    item: &Value,
    path: &str,
    out: &mut Out,
) -> Result<(), FromTemplateError> {
    let sent = item.get("radios").and_then(Value::as_array);
    let all_placed = sent.is_some_and(|r| !r.is_empty() && r.iter().all(has_place));
    let group = item
        .get("groupName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let found = group.and_then(|g| {
        current.iter().position(|t| {
            t.get("groupName").and_then(Value::as_str) == Some(g) && on_document(item, t)
        })
    });
    let Some(found) = found else {
        if all_placed {
            current.push(item.clone());
        } else if group.is_some() {
            return Err(invalid(path));
        } else {
            out.ignored.push(path.to_owned());
        }
        return Ok(());
    };
    let stored = current[found]
        .as_object_mut()
        .ok_or_else(|| invalid(path))?;
    if let Some(i) = item.as_object() {
        for (k, v) in i {
            if k != "radios" {
                stored.insert(k.clone(), v.clone());
            }
        }
    }
    let Some(sent) = sent else {
        return Ok(());
    };
    let radios = list_in(stored, "radios", &format!("{path}.radios"))?;
    for (j, radio) in sent.iter().enumerate() {
        let value = text(radio.get("value"));
        match radios
            .iter_mut()
            .find(|r| value.is_some() && text(r.get("value")) == value)
        {
            Some(r) => overlay(r, radio),
            None if has_place(radio) => radios.push(radio.clone()),
            None => return Err(invalid(format!("{path}.radios[{j}]"))),
        }
    }
    Ok(())
}

/// The template's custom fields with the request's added; a request field
/// with the name of one in the same list replaces its value.
fn merge_custom_fields(template: Option<&Value>, request: Option<&Value>) -> Option<Value> {
    let template = template.filter(|v| !v.is_null());
    let request = request.filter(|v| !v.is_null());
    let (mut merged, r) = match (template, request) {
        (None, None) => return None,
        (Some(t), None) => return Some(t.clone()),
        (None, Some(r)) => return Some(r.clone()),
        (Some(t), Some(r)) => (t.clone(), r),
    };
    let (Some(m), Some(r)) = (merged.as_object_mut(), r.as_object()) else {
        return Some(r.clone());
    };
    for (list, fields) in r {
        let Some(fields) = fields.as_array() else {
            m.insert(list.clone(), fields.clone());
            continue;
        };
        let Ok(have) = list_in(m, list, list) else {
            m.insert(list.clone(), Value::Array(fields.clone()));
            continue;
        };
        for f in fields {
            let name = f.get("name").and_then(Value::as_str);
            match have
                .iter_mut()
                .find(|h| name.is_some() && h.get("name").and_then(Value::as_str) == name)
            {
                Some(h) => {
                    if let (Some(h), Some(v)) = (h.as_object_mut(), f.get("value")) {
                        h.insert("value".to_owned(), v.clone());
                    }
                }
                None => have.push(f.clone()),
            }
        }
    }
    Some(merged)
}

/// The fields of two joined recipients that may not differ (spec §6).
const PHONE_FIELDS: [&str; 8] = [
    "deliveryMethod",
    "phoneNumber",
    "additionalNotifications",
    "identityVerification",
    "requireIdLookup",
    "idCheckConfigurationName",
    "smsAuthentication",
    "phoneAuthentication",
];
// Formatted numbers in otherwise equal requests name the same contact.
fn contact_value(key: &str, v: &Value) -> Value {
    match v {
        Value::String(s) if matches!(key, "countryCode" | "number" | "senderProvidedNumbers") => {
            let digits: String = s.chars().filter(char::is_ascii_digit).collect();
            if key == "senderProvidedNumbers" && !s.starts_with('+') {
                Value::String(format!("1{digits}"))
            } else {
                Value::String(digits)
            }
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| contact_value(key, v)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), contact_value(k, v)))
                .collect(),
        ),
        _ => v.clone(),
    }
}
const MUST_AGREE: [&str; 4] = ["clientUserId", "accessCode", "note", "emailNotification"];

/// One template of a composite item, in the order it is applied.
struct Part<'a> {
    sequence: u64,
    /// 0 for a server template, 1 for an inline one: a server template
    /// comes first of two with the same `sequence`.
    rank: u8,
    template_id: Option<&'a str>,
    /// The stored template, or the inline template as sent.
    value: &'a Value,
    path: String,
}

/// `sequence`: a whole number from 1, sent as a number or as text.
fn sequence(v: &Value, path: &str) -> Result<u64, FromTemplateError> {
    let n = match v.get("sequence") {
        Some(Value::String(s)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse::<u64>().ok()
        }
        Some(Value::Number(n)) => n.as_u64(),
        _ => None,
    };
    n.filter(|n| *n >= 1)
        .ok_or_else(|| invalid(format!("{path}.sequence")))
}

/// Whether a signer is left whom preparation could give a document's fields.
fn has_signer(recipients: Option<&Map<String, Value>>) -> bool {
    ["signers", "inPersonSigners"].iter().any(|list| {
        recipients
            .and_then(|r| r.get(*list))
            .and_then(Value::as_array)
            .is_some_and(|people| !people.is_empty())
    })
}

/// A document of a single template loses the assignment to a role that was
/// left out. If its fields would then go to another signer, the request is
/// refused, as in a composite (D-0215).
fn drop_assignments(documents: &mut Value, recipients: &Value) -> Result<(), FromTemplateError> {
    let ids: BTreeSet<String> = RECIPIENT_LISTS
        .iter()
        .filter_map(|list| recipients.get(*list)?.as_array())
        .flatten()
        .filter_map(|r| text(r.get("recipientId")))
        .collect();
    let field = "assignTabsToRecipientId";
    for (j, d) in documents.as_array_mut().into_iter().flatten().enumerate() {
        if text(d.get(field)).is_none_or(|id| id.is_empty() || ids.contains(&id)) {
            continue;
        }
        if is_true(d.get("transformPdfFields")) && has_signer(recipients.as_object()) {
            return Err(invalid(format!("documents[{j}].{field}")));
        }
        if let Some(d) = d.as_object_mut() {
            d.remove(field);
        }
    }
    Ok(())
}

/// One item of `compositeTemplates` put together on its own.
struct Item {
    // All IDs a role had before later overlays replaced its recipientId.
    role_ids: BTreeMap<String, BTreeSet<String>>,
    document_path: String,
    documents: Vec<(Value, DocumentFrom)>,
    /// Whether the item sent `document`: every tab of the item goes onto it.
    one_document: bool,
    recipients: Value,
    subject: Option<Value>,
    blurb: Option<Value>,
    custom_fields: Option<Value>,
}

/// Spec §6: each item put together, then the items joined in their order.
fn resolve_composite(
    request: &Map<String, Value>,
    templates: &BTreeMap<String, Value>,
) -> Result<Resolved, FromTemplateError> {
    for field in ["documents", "recipients", "templateId", "templateRoles"] {
        if request.get(field).is_some_and(|v| !v.is_null()) {
            return Err(invalid(field));
        }
    }
    let items = request
        .get("compositeTemplates")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("compositeTemplates"))?;
    if items.len() > MAX_COMPOSITE_TEMPLATES {
        return Err(invalid("compositeTemplates"));
    }
    let templates_used = template_ids(&Value::Object(request.clone()))?;
    let mut out = Out::default();
    let mut joined = Map::new();
    let mut next_recipient: u64 = 1;
    let mut dropped_transform = None;
    let mut documents: Vec<Value> = Vec::new();
    let mut sources: Vec<DocumentSource> = Vec::new();
    let (mut subject, mut blurb, mut custom_fields) = (None, None, None);
    for (i, item) in items.iter().enumerate() {
        let at = format!("compositeTemplates[{i}]");
        if !item.is_object() {
            return Err(invalid(at));
        }
        if present(item, "pdfMetaDataTemplateSequence") {
            return Err(invalid(format!("{at}.pdfMetaDataTemplateSequence")));
        }
        let built = build_item(i, item, &at, templates, &mut out)?;
        let mut map: BTreeMap<String, String> = BTreeMap::new();
        let mut ids = Vec::new();
        let first_doc = documents.len();
        for (mut d, from) in built.documents {
            let new_id = (documents.len() + 1).to_string();
            let old = text(d.get("documentId"));
            let doc = d
                .as_object_mut()
                .ok_or_else(|| invalid(format!("{at}.document")))?;
            // `htmlDefinition.documentId` names the document itself (Plan
            // 2.4 spec §3): it follows the new ID when it named the old one.
            if let Some(Value::Object(html)) = doc.get_mut("htmlDefinition")
                && old.is_some()
                && text(html.get("documentId")) == old
            {
                html.insert("documentId".to_owned(), Value::String(new_id.clone()));
            }
            doc.insert("documentId".to_owned(), Value::String(new_id.clone()));
            if let Some(old) = old {
                map.insert(old, new_id.clone());
            }
            documents.push(d);
            sources.push(DocumentSource {
                document_id: new_id.clone(),
                from,
                recipients: None,
            });
            ids.push(new_id);
        }
        let all_to = if built.one_document {
            ids.first().cloned()
        } else {
            None
        };
        let sole = (ids.len() == 1).then(|| ids[0].clone());
        let mut recipients = built.recipients;
        let mut visibility = BTreeMap::new();
        let local_ids = |r: &Value| {
            r.get("roleName")
                .and_then(Value::as_str)
                .and_then(|role| built.role_ids.get(role))
                .cloned()
                .unwrap_or_else(|| text(r.get("recipientId")).into_iter().collect())
        };
        let mut local = BTreeMap::<String, BTreeSet<Option<String>>>::new();
        // Each role the item gives, with the recipients it was given to.
        let mut local_roles = BTreeMap::<String, BTreeSet<String>>::new();
        for list in RECIPIENT_LISTS {
            let (name, email) = person_fields(list);
            for r in recipients[list].as_array().into_iter().flatten() {
                if group_of(r.get("signingGroupId")).is_none()
                    && !non_empty(r.get(name))
                    && !non_empty(r.get(email))
                    && r.get("phoneNumber").is_none()
                {
                    for old in local_ids(r) {
                        local.entry(old).or_default().insert(None);
                    }
                }
            }
        }
        leave_out_unfilled(&mut recipients, &mut out)?;
        let Value::Object(mut recipients) = recipients else {
            return Err(invalid(at));
        };
        // Numbered in this order, not in the alphabetical one of the map: a
        // sender who names one signer and a copy expects the signer to be 1.
        let known: Vec<_> = RECIPIENT_LISTS
            .iter()
            .filter_map(|list| recipients.remove_entry(*list))
            .collect();
        for (list, value) in known.into_iter().chain(recipients) {
            if !RECIPIENT_LISTS.contains(&list.as_str()) {
                // Not one this step knows: the create checks it as sent.
                joined.insert(list, value);
                continue;
            }
            let Value::Array(people) = value else {
                continue;
            };
            for mut r in people {
                place_documents(&mut r, &map, all_to.as_deref(), sole.as_deref(), &at)?;
                let old_ids = local_ids(&r);
                let role = r
                    .get("roleName")
                    .and_then(Value::as_str)
                    .filter(|role| !role.is_empty())
                    .map(str::to_owned);
                let new = join(
                    &mut joined,
                    &list,
                    r,
                    &mut next_recipient,
                    &at,
                    &mut visibility,
                )?;
                for old in old_ids {
                    local.entry(old).or_default().insert(Some(new.clone()));
                }
                if let Some(role) = role {
                    local_roles.entry(role).or_default().insert(new.clone());
                }
            }
        }
        // The item's recipients, by the IDs the item named them: an ID that
        // names several (or one left out) names none.
        let mut scope = BTreeMap::<String, ItemRecipient>::new();
        for (old, news) in &local {
            for new in news.iter().flatten() {
                let names = scope.entry(new.clone()).or_default();
                if news.len() == 1 {
                    names.ids.insert(old.clone());
                }
            }
        }
        for (role, news) in &local_roles {
            if let [new] = &news.iter().collect::<Vec<_>>()[..] {
                scope
                    .entry((*new).clone())
                    .or_default()
                    .roles
                    .insert(role.clone());
            }
        }
        for source in &mut sources[first_doc..] {
            source.recipients = Some(scope.clone());
        }
        for (j, d) in documents[first_doc..].iter_mut().enumerate() {
            let field = "assignTabsToRecipientId";
            if !present(d, field) || d[field] == "" {
                continue;
            }
            let path = if built.one_document {
                format!("{at}.document.{field}")
            } else {
                format!("{}.documents[{j}].{field}", built.document_path)
            };
            let old = text(d.get(field)).ok_or_else(|| invalid(&path))?;
            // An ambiguous local ID cannot safely assign fields either.
            match local
                .get(&old)
                .filter(|ids| ids.len() == 1)
                .and_then(|ids| ids.first())
            {
                Some(Some(new)) => d[field] = Value::String(new.clone()),
                Some(None) => {
                    if is_true(d.get("transformPdfFields")) {
                        dropped_transform = Some(path);
                    }
                    if let Some(doc) = d.as_object_mut() {
                        doc.remove(field);
                    }
                }
                None => return Err(invalid(path)),
            }
        }
        if built.subject.is_some() {
            subject = built.subject;
        }
        if built.blurb.is_some() {
            blurb = built.blurb;
        }
        custom_fields = merge_custom_fields(custom_fields.as_ref(), built.custom_fields.as_ref());
    }
    // Without an assignment, preparation would pick a different signer.
    if let Some(path) = dropped_transform
        && has_signer(Some(&joined))
    {
        return Err(invalid(path));
    }
    // A role left out of several items is named once.
    let mut seen = BTreeSet::new();
    out.left_out.retain(|r| seen.insert(r.clone()));
    let mut definition = request.clone();
    definition.remove("compositeTemplates");
    if definition
        .remove("customFields")
        .is_some_and(|v| !v.is_null())
    {
        out.ignored.push("customFields".to_owned());
    }
    for (field, applied) in [("emailSubject", subject), ("emailBlurb", blurb)] {
        if !non_empty(request.get(field)) {
            match applied {
                Some(v) => definition.insert(field.to_owned(), v),
                None => definition.remove(field),
            };
        }
    }
    if !documents.is_empty() {
        definition.insert("documents".to_owned(), Value::Array(documents));
    }
    definition.insert("recipients".to_owned(), Value::Object(joined));
    if let Some(f) = custom_fields {
        definition.insert("customFields".to_owned(), f);
    }
    Ok(Resolved {
        definition: Value::Object(definition),
        roles_left_out: out.left_out,
        ignored: out.ignored,
        brands: out.brands,
        templates_used,
        documents: sources,
    })
}

/// Spec §6, "Inside one item": the templates applied by `sequence`.
fn build_item(
    i: usize,
    item: &Value,
    at: &str,
    templates: &BTreeMap<String, Value>,
    out: &mut Out,
) -> Result<Item, FromTemplateError> {
    let mut parts: Vec<Part<'_>> = Vec::new();
    for (key, rank) in [("serverTemplates", 0u8), ("inlineTemplates", 1)] {
        let Some(list) = item.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        let list = list
            .as_array()
            .ok_or_else(|| invalid(format!("{at}.{key}")))?;
        for (j, t) in list.iter().enumerate() {
            let path = format!("{at}.{key}[{j}]");
            if !t.is_object() {
                return Err(invalid(path));
            }
            let sequence = sequence(t, &path)?;
            let (template_id, value) = if rank == 0 {
                let id = t
                    .get("templateId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid(format!("{path}.templateId")))?;
                let stored =
                    templates
                        .get(id)
                        .ok_or_else(|| FromTemplateError::TemplateDoesNotExist {
                            template_id: id.to_owned(),
                        })?;
                (Some(id), stored)
            } else {
                (None, t)
            };
            parts.push(Part {
                sequence,
                rank,
                template_id,
                value,
                path,
            });
        }
    }
    // Stable: of two with the same place, the order in the request.
    parts.sort_by_key(|p| (p.sequence, p.rank));

    let composite_template_id = text(item.get("compositeTemplateId"));
    let from_request = |d: &Value| DocumentFrom::Request {
        item: i,
        composite_template_id: composite_template_id.clone(),
        document_id: text(d.get("documentId")).unwrap_or_default(),
    };
    let mut document_path = String::new();
    let (documents, one_document) = match item.get("document").filter(|v| !v.is_null()) {
        Some(doc) => {
            if !doc.is_object() {
                return Err(invalid(format!("{at}.document")));
            }
            // The document takes the place of a server template's: the tabs
            // of a second one would be lost.
            if let Some(p) = parts
                .iter()
                .find(|p| p.rank == 0 && documents_of(p.value).len() > 1)
            {
                return Err(invalid(p.path.clone()));
            }
            out.documents += 1;
            if out.documents > crate::envelope::MAX_ITEMS {
                return Err(invalid(at));
            }
            (vec![(doc.clone(), from_request(doc))], true)
        }
        None => {
            let first = parts.iter().find(|p| !documents_of(p.value).is_empty());
            if let Some(p) = first {
                document_path = p.path.clone();
                out.documents += documents_of(p.value).len();
                if out.documents > crate::envelope::MAX_ITEMS {
                    return Err(invalid(at));
                }
                let mut seen = BTreeSet::new();
                for (j, d) in documents_of(p.value).iter().enumerate() {
                    if let Some(old) = text(d.get("documentId"))
                        && !seen.insert(old)
                    {
                        return Err(invalid(format!("{}.documents[{j}].documentId", p.path)));
                    }
                }
            }
            let docs = first.map_or_else(Vec::new, |p| {
                documents_of(p.value)
                    .iter()
                    .map(|d| {
                        let from = match p.template_id {
                            Some(id) => DocumentFrom::Template {
                                template_id: id.to_owned(),
                                document_id: text(d.get("documentId")).unwrap_or_default(),
                            },
                            None => from_request(d),
                        };
                        (d.clone(), from)
                    })
                    .collect()
            });
            (docs, false)
        }
    };

    let mut role_ids = BTreeMap::<String, BTreeSet<String>>::new();
    let mut recipients = Value::Object(Map::new());
    let (mut subject, mut blurb, mut custom_fields) = (None, None, None);
    for p in &parts {
        if let Some(rs) = p.value.get("recipients").filter(|v| !v.is_null()) {
            let rs = rs
                .as_object()
                .ok_or_else(|| invalid(format!("{}.recipients", p.path)))?;
            for (list, people) in rs {
                if people.is_null() {
                    continue;
                }
                if !RECIPIENT_LISTS.contains(&list.as_str()) {
                    if let Some(m) = recipients.as_object_mut() {
                        m.insert(list.clone(), people.clone());
                    }
                    continue;
                }
                let people = people
                    .as_array()
                    .ok_or_else(|| invalid(format!("{}.recipients.{list}", p.path)))?;
                for (k, r) in people.iter().enumerate() {
                    let path = format!("{}.recipients.{list}[{k}]", p.path);
                    if let Some(role) = r
                        .get("roleName")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        && let Some(id) = text(r.get("recipientId"))
                    {
                        role_ids.entry(role.to_owned()).or_default().insert(id);
                    }
                    // Charge each expansion before copying it, even for roles later omitted or joined.
                    out.recipients += 1;
                    out.tabs += r
                        .get("tabs")
                        .and_then(Value::as_object)
                        .into_iter()
                        .flat_map(|t| t.values())
                        .filter_map(Value::as_array)
                        .map(Vec::len)
                        .sum::<usize>();
                    if out.recipients > crate::envelope::MAX_ITEMS
                        || out.tabs > crate::tabs::MAX_TABS_PER_REQUEST
                    {
                        return Err(invalid(path));
                    }
                    if p.rank == 0
                        && let Some(id) =
                            text(item.get("document").and_then(|d| d.get("documentId")))
                    {
                        let mut normalized = r.clone();
                        place_documents(&mut normalized, &BTreeMap::new(), Some(&id), None, at)?;
                        apply_recipient(&mut recipients, list, &normalized, &path, out)?;
                    } else {
                        apply_recipient(&mut recipients, list, r, &path, out)?;
                    }
                }
            }
        }
        let envelope = if p.rank == 0 {
            Some(p.value)
        } else {
            p.value.get("envelope")
        };
        if let Some(e) = envelope {
            out.brand(e)?;
            if non_empty(e.get("emailSubject")) {
                subject = e.get("emailSubject").cloned();
            }
            if non_empty(e.get("emailBlurb")) {
                blurb = e.get("emailBlurb").cloned();
            }
        }
        custom_fields = merge_custom_fields(custom_fields.as_ref(), p.value.get("customFields"));
    }
    Ok(Item {
        role_ids,
        document_path,
        documents,
        one_document,
        recipients,
        subject,
        blurb,
        custom_fields,
    })
}

/// A recipient of a later template: with the `roleName` of one already
/// there it changes that one (what is sent replaces what is there, its tabs
/// by §5.2); else it is added.
fn apply_recipient(
    recipients: &mut Value,
    list: &str,
    r: &Value,
    path: &str,
    out: &mut Out,
) -> Result<(), FromTemplateError> {
    let sent = r.as_object().ok_or_else(|| invalid(path))?;
    let role = sent
        .get("roleName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(role) = role
        && let Some((found, index)) = find_role(recipients, role)
    {
        // A role kept in another list would change the kind of recipient:
        // our choice is to refuse it.
        if found != list {
            return Err(invalid(format!("{path}.roleName")));
        }
        let target = recipients[found][index]
            .as_object_mut()
            .ok_or_else(|| invalid(path))?;
        for keys in [&PHONE_FIELDS[..3], &PHONE_FIELDS[3..]] {
            if keys.iter().any(|k| sent.contains_key(*k)) {
                for &k in keys {
                    target.remove(k);
                }
            }
        }
        for (k, v) in sent {
            if k != "tabs" {
                target.insert(k.clone(), v.clone());
            }
        }
        if let Some(tabs) = sent.get("tabs").filter(|v| !v.is_null()) {
            apply_tabs(target, tabs, &format!("{path}.tabs"), out)?;
        }
        return Ok(());
    }
    let all = recipients.as_object_mut().ok_or_else(|| invalid(path))?;
    list_in(all, list, path)?.push(r.clone());
    Ok(())
}

/// Moves a recipient's tabs (and `excludedDocuments`) onto the item's
/// renumbered documents. A tab naming a document the item lacks is
/// `INVALID_REQUEST_PARAMETER`; one naming none goes onto the item's only
/// document, if it has one.
fn place_documents(
    r: &mut Value,
    map: &BTreeMap<String, String>,
    all_to: Option<&str>,
    sole: Option<&str>,
    at: &str,
) -> Result<(), FromTemplateError> {
    let new_id = |old: Option<String>| -> Result<Option<String>, FromTemplateError> {
        if let Some(to) = all_to {
            return Ok(Some(to.to_owned()));
        }
        match old {
            Some(old) => map
                .get(&old)
                .cloned()
                .map(Some)
                .ok_or_else(|| invalid(format!("{at}.documentId"))),
            None => Ok(sole.map(str::to_owned)),
        }
    };
    let move_tab = |tab: &mut Value| -> Result<(), FromTemplateError> {
        if let Some(t) = tab.as_object_mut()
            && let Some(id) = new_id(text(t.get("documentId")))?
        {
            t.insert("documentId".to_owned(), Value::String(id));
        }
        Ok(())
    };
    if let Some(tabs) = r.get_mut("tabs").and_then(Value::as_object_mut) {
        for (list, items) in tabs.iter_mut() {
            let Some(items) = items.as_array_mut() else {
                continue;
            };
            for tab in items {
                move_tab(tab)?;
                if list == "radioGroupTabs"
                    && let Some(radios) = tab.get_mut("radios").and_then(Value::as_array_mut)
                {
                    for radio in radios {
                        if radio.get("documentId").is_some_and(|v| !v.is_null()) {
                            move_tab(radio)?;
                        }
                    }
                }
            }
        }
    }
    if let Some(excluded) = r.get_mut("excludedDocuments").and_then(Value::as_array_mut) {
        for d in excluded.iter_mut() {
            if let Some(id) = new_id(text(Some(d)))? {
                *d = Value::String(id);
            }
        }
    }
    Ok(())
}

/// Sets a recipient's ID, and the `recipientId` of each of its tabs that
/// names one.
fn set_recipient_id(r: &mut Map<String, Value>, id: &str) {
    r.insert("recipientId".to_owned(), Value::String(id.to_owned()));
    if let Some(tabs) = r.get_mut("tabs").and_then(Value::as_object_mut) {
        for items in tabs.values_mut() {
            for tab in items.as_array_mut().into_iter().flatten() {
                if let Some(t) = tab.as_object_mut()
                    && t.contains_key("recipientId")
                {
                    t.insert("recipientId".to_owned(), Value::String(id.to_owned()));
                }
            }
        }
    }
}

/// Whether two recipients of the same list are one person at one step: the
/// same name, address and `routingOrder` (1 when not sent; our choice).
fn same_person(list: &str, a: &Value, b: &Value) -> bool {
    let (name, email) = person_fields(list);
    let order = |v: &Value| text(v.get("routingOrder")).unwrap_or_else(|| "1".to_owned());
    let s = |v: &Value, f: &str| v.get(f).and_then(Value::as_str).map(str::to_owned);
    let group = |v: &Value| text(group_of(v.get("signingGroupId")));
    if group(a).is_some() || group(b).is_some() {
        return group(a) == group(b) && order(a) == order(b);
    }
    s(a, name).is_some()
        && s(a, name) == s(b, name)
        && match (s(a, email), s(b, email)) {
            (Some(x), Some(y)) => same_email(&x, &y),
            (None, None) => a.get("phoneNumber").is_some() && b.get("phoneNumber").is_some(),
            _ => false,
        }
        && order(a) == order(b)
        && (list != "inPersonSigners"
            || (a.get("signerName") == b.get("signerName")
                && a.get("signerEmail") == b.get("signerEmail")))
}

/// Spec §6, "Joined": a recipient becomes one with an earlier equal one,
/// with all their tabs, or is added with the next `recipientId`.
fn join(
    joined: &mut Map<String, Value>,
    list: &str,
    r: Value,
    next: &mut u64,
    at: &str,
    visibility: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<String, FromTemplateError> {
    let Value::Object(mut r) = r else {
        return Err(invalid(format!("{at}.recipients.{list}")));
    };
    let people = list_in(joined, list, list)?;
    let excluded = r
        .get("excludedDocuments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| text(Some(v)))
        .collect::<BTreeSet<_>>();
    let r_value = Value::Object(r.clone());
    let Some(existing) = people.iter_mut().find(|p| same_person(list, p, &r_value)) else {
        let id = next.to_string();
        set_recipient_id(&mut r, &id);
        visibility.insert(id.clone(), excluded);
        *next += 1;
        people.push(Value::Object(r));
        return Ok(id);
    };
    let existing = existing
        .as_object_mut()
        .ok_or_else(|| invalid(format!("{at}.recipients.{list}")))?;
    let id = text(existing.get("recipientId")).unwrap_or_default();
    if let Some(previous) = visibility.insert(id.clone(), excluded.clone())
        && previous != excluded
    {
        return Err(invalid(format!("{at}.recipients.{list}.excludedDocuments")));
    }
    set_recipient_id(&mut r, &id);
    for (k, v) in r {
        if k == "recipientId" || v.is_null() {
            continue;
        }
        if k == "excludedDocuments" && v.is_array() {
            let have = existing
                .entry(k)
                .or_insert_with(|| Value::Array(Vec::new()));
            if have.is_null() {
                *have = Value::Array(Vec::new());
            }
            let have = have
                .as_array_mut()
                .ok_or_else(|| invalid(format!("{at}.excludedDocuments")))?;
            for d in v.as_array().into_iter().flatten() {
                if !have.contains(d) {
                    have.push(d.clone());
                }
            }
            continue;
        }
        if k == "tabs" {
            let Value::Object(tabs) = v else { continue };
            let have = existing
                .entry("tabs")
                .or_insert_with(|| Value::Object(Map::new()));
            if have.is_null() {
                *have = Value::Object(Map::new());
            }
            let have = have
                .as_object_mut()
                .ok_or_else(|| invalid(format!("{at}.recipients.{list}.tabs")))?;
            for (tab_list, items) in tabs {
                let Value::Array(items) = items else { continue };
                list_in(have, &tab_list, &tab_list)?.extend(items);
            }
            continue;
        }
        match existing.get(&k).filter(|x| !x.is_null()) {
            None => {
                existing.insert(k, v);
            }
            Some(x)
                if *x != v
                    && (MUST_AGREE.contains(&k.as_str())
                        || (PHONE_FIELDS.contains(&k.as_str())
                            && contact_value(&k, x) != contact_value(&k, &v))) =>
            {
                return Err(invalid(format!("{at}.recipients.{list}.{k}")));
            }
            Some(_) => {}
        }
    }
    Ok(id)
}
