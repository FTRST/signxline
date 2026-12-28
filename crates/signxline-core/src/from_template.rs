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
}

/// Whether the request is made from templates.
pub fn uses_templates(request: &Value) -> bool {
    present(request, "templateId") || present(request, "compositeTemplates")
}

/// A field that is there and not `null`.
fn present(v: &Value, key: &str) -> bool {
    v.get(key).is_some_and(|x| !x.is_null())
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
    if ids.len() > MAX_STORED_TEMPLATES {
        return Err(invalid("compositeTemplates"));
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
        // Built with spec §6.
        return Err(invalid("compositeTemplates"));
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
        definition.insert("documents".to_owned(), docs.clone());
    }
    definition.insert("recipients".to_owned(), recipients);
    match merge_custom_fields(template.get("customFields"), request.get("customFields")) {
        Some(f) => definition.insert("customFields".to_owned(), f),
        None => definition.remove("customFields"),
    };
    Ok(Resolved {
        definition: Value::Object(definition),
        roles_left_out: out.left_out,
        ignored: out.ignored,
        templates_used: vec![id.to_owned()],
    })
}

#[derive(Default)]
struct Out {
    left_out: Vec<String>,
    ignored: Vec<String>,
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
            match (non_empty(r.get(name_field)), non_empty(r.get(email_field))) {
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
